import '@testing-library/jest-dom/vitest'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { act, fireEvent, render } from '@testing-library/react'
import { useRef, useState, type ReactElement } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ScrollThumb, type ScrollThumbProps } from './ScrollThumb'

// jsdom lays nothing out: the scroller's heights are set by hand, as a browser would measure them.
function sized(el: HTMLElement, view: number, content: number): void {
  Object.defineProperty(el, 'clientHeight', { configurable: true, value: view })
  Object.defineProperty(el, 'scrollHeight', { configurable: true, value: content })
}

function Scroller({ swap }: { swap: { current: (long: boolean) => void } }) {
  const ref = useRef<HTMLDivElement>(null)
  const [long, setLong] = useState(false)
  swap.current = setLong
  return (
    <div>
      <div ref={ref} data-testid="scroller">{long ? <ul>{Array.from({ length: 40 }, (_, i) => <li key={i}>{i}</li>)}</ul> : <p>Nothing here</p>}</div>
      <ScrollThumb target={ref} length={50} />
    </div>
  )
}

function Plain({ tone, size }: Pick<ScrollThumbProps, 'tone' | 'size'>) {
  const ref = useRef<HTMLDivElement>(null)
  return (
    <div>
      <div ref={ref} data-testid="scroller" />
      <ScrollThumb target={ref} length={50} tone={tone} size={size} />
    </div>
  )
}

/** A 50px pill on a 100px track over 400px of content, 100px of it in view. */
function overflowing(scroller: HTMLElement, track: HTMLElement): void {
  sized(scroller, 100, 400)
  Object.defineProperty(track, 'clientHeight', { configurable: true, value: 100 })
  fireEvent.scroll(scroller)
}

/** Records what is observed, and lets a test report a resize. */
class ResizeObserverStub {
  static instances: ResizeObserverStub[] = []
  targets = new Set<Element>()
  constructor(private readonly callback: () => void) {
    ResizeObserverStub.instances.push(this)
  }
  observe(target: Element) {
    this.targets.add(target)
  }
  unobserve(target: Element) {
    this.targets.delete(target)
  }
  disconnect() {
    this.targets.clear()
  }
  resize() {
    this.callback()
  }
}

afterEach(() => {
  vi.unstubAllGlobals()
  ResizeObserverStub.instances = []
})

describe('ScrollThumb', () => {
  it('is hidden from assistive technology and reports its axis and tone', () => {
    const swap = { current: (() => {}) as (long: boolean) => void }
    const { container } = render(<Scroller swap={swap} />)
    const track = container.querySelector('[aria-hidden="true"]') as HTMLElement
    expect(track).toHaveAttribute('data-axis', 'y')
    expect(track).toHaveAttribute('data-tone', 'outline')
    expect(track).not.toHaveAttribute('data-scrolls')
  })

  it('follows content swapped inside a scroller whose own box keeps its size', async () => {
    vi.stubGlobal('ResizeObserver', ResizeObserverStub)
    const swap = { current: (() => {}) as (long: boolean) => void }
    const { getByTestId, container } = render(<Scroller swap={swap} />)
    const scroller = getByTestId('scroller')
    const thumb = container.querySelector('[aria-hidden="true"] > span') as HTMLElement
    sized(scroller, 100, 100)
    Object.defineProperty(thumb.parentElement!, 'clientHeight', { configurable: true, value: 100 })
    // Everything fits: hidden.
    await act(async () => swap.current(false))
    expect(thumb.style.visibility).toBe('hidden')
    // The long content comes in with no scroll and no resize of the scroller.
    sized(scroller, 100, 400)
    await act(async () => swap.current(true))
    await act(async () => {})
    expect(thumb.style.visibility).toBe('visible')
    expect(thumb.style.height).toBe('50px')
  })

  it('scrolls by a drag of the pill and by a press on its track', async () => {
    vi.stubGlobal('ResizeObserver', ResizeObserverStub)
    const swap = { current: (() => {}) as (long: boolean) => void }
    const { getByTestId, container } = render(<Scroller swap={swap} />)
    const scroller = getByTestId('scroller')
    const thumb = container.querySelector('[aria-hidden="true"] > span') as HTMLElement
    const track = thumb.parentElement!
    // A 50px pill on a 100px track over 300px of hidden content: 6px of content for each pixel of the pill.
    sized(scroller, 100, 400)
    Object.defineProperty(track, 'clientHeight', { configurable: true, value: 100 })
    await act(async () => swap.current(true))
    await act(async () => {})
    expect(track.hasAttribute('data-scrolls')).toBe(true)

    fireEvent.pointerDown(thumb, { button: 0, pointerId: 1, clientY: 10 })
    fireEvent.pointerMove(track, { pointerId: 1, clientY: 35 })
    expect(scroller.scrollTop).toBe(150)
    // Past the end of the track it stops at the end of the content.
    fireEvent.pointerMove(track, { pointerId: 1, clientY: 500 })
    expect(scroller.scrollTop).toBe(300)
    fireEvent.pointerUp(track, { pointerId: 1, clientY: 500 })
    fireEvent.pointerMove(track, { pointerId: 1, clientY: 0 })
    expect(scroller.scrollTop).toBe(300)

    // A press on the track puts the pill's middle under the pointer.
    fireEvent.pointerDown(track, { button: 0, pointerId: 2, clientY: 40 })
    expect(scroller.scrollTop).toBe(90)
    fireEvent.pointerUp(track, { pointerId: 2, clientY: 40 })

    // Nothing to scroll: the track takes no press.
    sized(scroller, 100, 100)
    await act(async () => swap.current(false))
    await act(async () => {})
    expect(track.hasAttribute('data-scrolls')).toBe(false)
  })

  it('follows a swap of content where ResizeObserver does not exist', async () => {
    vi.stubGlobal('ResizeObserver', undefined)
    const swap = { current: (() => {}) as (long: boolean) => void }
    const { getByTestId, container } = render(<Scroller swap={swap} />)
    const scroller = getByTestId('scroller')
    const thumb = container.querySelector('[aria-hidden="true"] > span') as HTMLElement
    Object.defineProperty(thumb.parentElement!, 'clientHeight', { configurable: true, value: 100 })
    sized(scroller, 100, 400)
    await act(async () => swap.current(true))
    await act(async () => {})
    expect(thumb.style.visibility).toBe('visible')
  })

  it('watches the content that comes in, and follows a resize of it', async () => {
    vi.stubGlobal('ResizeObserver', ResizeObserverStub)
    const swap = { current: (() => {}) as (long: boolean) => void }
    const { getByTestId, container } = render(<Scroller swap={swap} />)
    const scroller = getByTestId('scroller')
    const thumb = container.querySelector('[aria-hidden="true"] > span') as HTMLElement
    const track = thumb.parentElement!
    Object.defineProperty(track, 'clientHeight', { configurable: true, value: 100 })
    const [observer] = ResizeObserverStub.instances
    expect(observer!.targets.has(scroller)).toBe(true)
    expect(observer!.targets.has(track)).toBe(true)

    sized(scroller, 100, 100)
    await act(async () => swap.current(true))
    await act(async () => {})
    const list = scroller.querySelector('ul')!
    expect(observer!.targets.has(list)).toBe(true)
    expect(thumb.style.visibility).toBe('hidden')

    // The list grows with no scroll and no change of children: only the observer reports it.
    sized(scroller, 100, 400)
    act(() => observer!.resize())
    expect(thumb.style.visibility).toBe('visible')

    await act(async () => swap.current(false))
    await act(async () => {})
    expect(observer!.targets.has(list)).toBe(false)
  })

  it('draws the web and dark tones with their own classes and keeps the outline as the base', () => {
    for (const tone of ['web', 'dark', 'solid'] as const) {
      const { container, unmount } = render(<Plain tone={tone} />)
      const track = container.querySelector('[aria-hidden="true"]') as HTMLElement
      expect(track).toHaveAttribute('data-tone', tone)
      expect(track.classList.contains(tone)).toBe(true)
      unmount()
    }
    const { container } = render(<Plain />)
    const track = container.querySelector('[aria-hidden="true"]') as HTMLElement
    expect(['web', 'dark', 'solid', 'outline'].filter((tone) => track.classList.contains(tone))).toEqual([])
  })

  it('marks the dark tone at md, and no other tone or size', () => {
    const track = (ui: ReactElement): HTMLElement => {
      const { container, unmount } = render(ui)
      const el = container.querySelector('[aria-hidden="true"]') as HTMLElement
      unmount()
      return el
    }
    expect(track(<Plain tone="dark" size="md" />)).toHaveAttribute('data-size', 'md')
    expect(track(<Plain tone="dark" />)).not.toHaveAttribute('data-size')
    expect(track(<Plain tone="dark" size="lg" />)).not.toHaveAttribute('data-size')
    expect(track(<Plain size="md" />)).not.toHaveAttribute('data-size')
  })

  it('moves the pill with a scroll that does not come from it, such as the keyboard', () => {
    const { getByTestId, container } = render(<Plain tone="web" />)
    const scroller = getByTestId('scroller')
    const thumb = container.querySelector('[aria-hidden="true"] > span') as HTMLElement
    overflowing(scroller, thumb.parentElement!)
    expect(thumb.style.transform).toBe('translateY(0px)')
    scroller.scrollTop = 300
    fireEvent.scroll(scroller)
    expect(thumb.style.transform).toBe('translateY(50px)')
    scroller.scrollTop = 150
    fireEvent.scroll(scroller)
    expect(thumb.style.transform).toBe('translateY(25px)')
  })

  it('ignores a press that is not the main button and a move of another pointer', () => {
    const { getByTestId, container } = render(<Plain tone="web" />)
    const scroller = getByTestId('scroller')
    const thumb = container.querySelector('[aria-hidden="true"] > span') as HTMLElement
    const track = thumb.parentElement!
    overflowing(scroller, track)

    fireEvent.pointerDown(track, { button: 2, pointerId: 1, clientY: 90 })
    fireEvent.pointerMove(track, { pointerId: 1, clientY: 95 })
    expect(scroller.scrollTop).toBe(0)

    fireEvent.pointerDown(thumb, { button: 0, pointerId: 1, clientY: 10 })
    fireEvent.pointerMove(track, { pointerId: 2, clientY: 40 })
    expect(scroller.scrollTop).toBe(0)
    fireEvent.pointerCancel(track, { pointerId: 1 })
    fireEvent.pointerMove(track, { pointerId: 1, clientY: 40 })
    expect(scroller.scrollTop).toBe(0)
  })

  it('takes no press and stays hidden while everything fits', () => {
    const { getByTestId, container } = render(<Plain tone="web" />)
    const scroller = getByTestId('scroller')
    const thumb = container.querySelector('[aria-hidden="true"] > span') as HTMLElement
    const track = thumb.parentElement!
    sized(scroller, 100, 100)
    Object.defineProperty(track, 'clientHeight', { configurable: true, value: 100 })
    fireEvent.scroll(scroller)
    expect(thumb.style.visibility).toBe('hidden')
    expect(track.hasAttribute('data-scrolls')).toBe(false)
    fireEvent.pointerDown(track, { button: 0, pointerId: 1, clientY: 90 })
    fireEvent.pointerMove(track, { pointerId: 1, clientY: 95 })
    expect(scroller.scrollTop).toBe(0)
  })

  it('stops following the scroller once it unmounts', () => {
    const { getByTestId, container, unmount } = render(<Plain tone="web" />)
    const scroller = getByTestId('scroller')
    const thumb = container.querySelector('[aria-hidden="true"] > span') as HTMLElement
    overflowing(scroller, thumb.parentElement!)
    unmount()
    scroller.scrollTop = 300
    expect(() => fireEvent.scroll(scroller)).not.toThrow()
    expect(thumb.style.transform).toBe('translateY(0px)')
  })
})

describe('ScrollThumb stylesheet', () => {
  // A bundle can carry this stylesheet again after a host's, so its default inset must lose to any host class.
  const css = readFileSync(join(process.cwd(), 'components/ScrollThumb/ScrollThumb.module.css'), 'utf8')
  const block = (selector: string) => {
    const start = css.indexOf(`\n${selector} {`)
    return start < 0 ? '' : css.slice(start, css.indexOf('}', start))
  }

  it('should keep the default top and bottom inset out of the class selector', () => {
    expect(block('.root')).not.toMatch(/\b(top|bottom)\s*:/)
  })

  it('should draw the dark tone at md 12px across, down the side or along the bottom, with a White 60 rim', () => {
    const rule = (selectors: string): string => {
      const start = css.indexOf(`\n${selectors} {`)
      return start < 0 ? '' : css.slice(start, css.indexOf('}', start))
    }
    expect(rule(".dark[data-size='md']:not(.x),\n.dark[data-size='md']:not(.x) .thumb")).toMatch(/\bwidth: var\(--dcl-space-12\);/)
    expect(rule(".dark[data-size='md'].x,\n.dark[data-size='md'].x .thumb")).toMatch(/\bheight: var\(--dcl-space-12\);/)
    expect(rule(".dark[data-size='md'] .thumb")).toMatch(/border-color: var\(--dcl-transparencies-white-60\);/)
  })

  it('should give the default inset no specificity', () => {
    expect(block(':where(.root)')).toMatch(/top: 0;[\s\S]*bottom: 0;/)
  })
})
