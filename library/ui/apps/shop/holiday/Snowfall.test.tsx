import { render, screen } from '@testing-library/react'
import { act } from 'react'
import { hydrateRoot } from 'react-dom/client'
import { renderToString } from 'react-dom/server'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Snowfall } from './Snowfall'

const motion = (reduce: boolean) =>
  vi.stubGlobal('matchMedia', (query: string) => ({ matches: reduce && query.includes('reduce'), media: query, addEventListener() {}, removeEventListener() {} }))

/**
 * A window whose media queries can change under the snow: the reader's motion preference, and the screen's density
 * (`devicePixelRatio` with it). Each query matches as the window stands now and is told when that changes.
 */
function changingWindow() {
  let reduce = false
  let dpr = 1
  const listeners = new Set<{ media: string; cb: () => void }>()
  const matches = (media: string) => (media.includes('reduce') ? reduce : media === `(resolution: ${dpr}dppx)`)
  vi.stubGlobal('devicePixelRatio', dpr)
  vi.stubGlobal('matchMedia', (media: string) => ({
    get matches() {
      return matches(media)
    },
    media,
    addEventListener: (_: string, cb: () => void) => void listeners.add({ media, cb }),
    removeEventListener: (_: string, cb: () => void) => listeners.forEach((l) => l.cb === cb && l.media === media && listeners.delete(l))
  }))
  const notify = (which: (media: string) => boolean) => act(() => [...listeners].filter((l) => which(l.media)).forEach((l) => l.cb()))
  return {
    reduceMotion: (next: boolean) => {
      reduce = next
      notify((m) => m.includes('reduce'))
    },
    density: (next: number) => {
      dpr = next
      vi.stubGlobal('devicePixelRatio', next)
      notify((m) => m.startsWith('(resolution'))
    },
    watching: () => [...listeners].map((l) => l.media)
  }
}

/** jsdom draws nothing (`getContext` is null), so the loop never runs without a context to draw on and frames to ask for. */
function drawable() {
  const ctx = {
    setTransform: vi.fn(),
    clearRect: vi.fn(),
    drawImage: vi.fn(),
    fillRect: vi.fn(),
    createRadialGradient: () => ({ addColorStop() {} }),
    fillStyle: '',
    globalAlpha: 1
  }
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(ctx as unknown as CanvasRenderingContext2D)
  const frames = new Map<number, FrameRequestCallback>()
  let next = 0
  const request = vi.fn((cb: FrameRequestCallback) => {
    frames.set(++next, cb)
    return next
  })
  const cancel = vi.fn((id: number) => void frames.delete(id))
  vi.stubGlobal('requestAnimationFrame', request)
  vi.stubGlobal('cancelAnimationFrame', cancel)
  /** Runs the frames asked for so far, at `now`. */
  const tick = (now: number) => {
    const due = [...frames.values()]
    frames.clear()
    due.forEach((cb) => cb(now))
  }
  return { ctx, request, cancel, tick, pending: () => frames.size }
}

const hide = (hidden: boolean) => {
  Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden })
  document.dispatchEvent(new Event('visibilitychange'))
}

afterEach(() => {
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
  Reflect.deleteProperty(document, 'hidden')
})

describe('when the Snowfall falls', () => {
  it('should draw each layer on its own canvas, hidden from assistive technology', () => {
    motion(false)
    // jsdom draws nothing: no context, so no loop, and no "not implemented" logged for it.
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null)
    render(
      <>
        <Snowfall depth="back" />
        <Snowfall depth="front" />
      </>
    )
    expect(screen.getByTestId('snowfall-back')).toHaveAttribute('aria-hidden', 'true')
    expect(screen.getByTestId('snowfall-back')).toHaveAttribute('data-depth', 'back')
    expect(screen.getByTestId('snowfall-front')).toHaveAttribute('data-depth', 'front')
  })

  it('should render nothing for a reader who asked for less motion', () => {
    motion(true)
    render(<Snowfall depth="back" />)
    expect(screen.queryByTestId('snowfall-back')).toBeNull()
  })
})

describe('when the snow runs', () => {
  it('should size its sheet to the window, at no more than 1.5 pixels per CSS pixel behind the page', () => {
    motion(false)
    drawable()
    vi.stubGlobal('innerWidth', 1280)
    vi.stubGlobal('innerHeight', 720)
    vi.stubGlobal('devicePixelRatio', 3)
    render(<Snowfall depth="back" />)
    const canvas = screen.getByTestId<HTMLCanvasElement>('snowfall-back')
    expect([canvas.width, canvas.height]).toEqual([1920, 1080])
    expect([canvas.style.width, canvas.style.height]).toEqual(['1280px', '720px'])
  })

  it('should draw the flakes on every frame and keep asking for the next', () => {
    motion(false)
    const { ctx, request, tick } = drawable()
    render(<Snowfall depth="back" />)
    expect(request).toHaveBeenCalledTimes(1)
    tick(16)
    tick(32)
    expect(ctx.clearRect).toHaveBeenCalledTimes(2)
    expect(ctx.drawImage).toHaveBeenCalled()
    expect(request).toHaveBeenCalledTimes(3)
  })

  it('should follow a resize of the window', () => {
    motion(false)
    drawable()
    vi.stubGlobal('devicePixelRatio', 1)
    vi.stubGlobal('innerWidth', 1280)
    vi.stubGlobal('innerHeight', 720)
    render(<Snowfall depth="front" />)
    const canvas = screen.getByTestId<HTMLCanvasElement>('snowfall-front')
    vi.stubGlobal('innerWidth', 390)
    vi.stubGlobal('innerHeight', 664)
    window.dispatchEvent(new Event('resize'))
    expect([canvas.width, canvas.height]).toEqual([390, 664])
    expect([canvas.style.width, canvas.style.height]).toEqual(['390px', '664px'])
  })

  it('should stop while the tab is hidden and pick up again when it is back', () => {
    motion(false)
    const { request, cancel, pending } = drawable()
    render(<Snowfall depth="back" />)
    hide(true)
    expect(cancel).toHaveBeenCalledTimes(1)
    expect(pending()).toBe(0)
    hide(false)
    expect(request).toHaveBeenCalledTimes(2)
    expect(pending()).toBe(1)
  })

  it('should keep its sheet and its flakes while a phone shows or hides its toolbars, and follow any larger change', () => {
    motion(false)
    const { ctx } = drawable()
    vi.stubGlobal('devicePixelRatio', 1)
    vi.stubGlobal('innerWidth', 390)
    vi.stubGlobal('innerHeight', 720)
    render(<Snowfall depth="back" />)
    const canvas = screen.getByTestId<HTMLCanvasElement>('snowfall-back')
    const sized = () => ctx.setTransform.mock.calls.length
    const resize = (height: number) => {
      vi.stubGlobal('innerHeight', height)
      window.dispatchEvent(new Event('resize'))
    }
    // The toolbars show: the page is shorter, the sheet a toolbar taller than it, untouched.
    resize(664)
    expect([canvas.height, sized()]).toEqual([720, 1])
    resize(720)
    expect([canvas.height, sized()]).toEqual([720, 1])
    // Taller than the sheet, or far shorter (a keyboard), is a new sheet.
    resize(800)
    expect([canvas.height, sized()]).toEqual([800, 2])
    resize(400)
    expect([canvas.height, sized()]).toEqual([400, 3])
  })

  it('should carry a flake the wind takes off the right edge round to the left, at the height it had', () => {
    motion(false)
    const { ctx, tick } = drawable()
    vi.stubGlobal('devicePixelRatio', 1)
    // 100 x 120 holds a single flake of the back layer.
    vi.stubGlobal('innerWidth', 100)
    vi.stubGlobal('innerHeight', 120)
    // Its draws, in order: a 2px flake at the top right (x 99, y 0), at the slowest fall, sway and swing.
    const draws = [0.5, 0.99, 0, 0, 0, 0, 0, 0.5]
    vi.spyOn(Math, 'random').mockImplementation(() => draws.shift() ?? 0.5)
    render(<Snowfall depth="back" />)
    for (let t = 1000; t <= 1600; t += 50) tick(t)
    const at = ctx.drawImage.mock.calls.map(([, x, y]) => ({ x: x as number, y: y as number }))
    expect(at.some((p) => p.x < 0)).toBe(true)
    // Never sent back to the top: it keeps falling all the way.
    at.slice(1).forEach((p, i) => expect(p.y).toBeGreaterThanOrEqual(at[i]!.y))
  })

  it('should resize its sheet when the screen density changes, and watch the new one', () => {
    const media = changingWindow()
    drawable()
    vi.stubGlobal('innerWidth', 1280)
    vi.stubGlobal('innerHeight', 720)
    render(<Snowfall depth="back" />)
    const canvas = screen.getByTestId<HTMLCanvasElement>('snowfall-back')
    expect(canvas.width).toBe(1280)
    media.density(2)
    // Capped at 1.5 pixels per CSS pixel.
    expect(canvas.width).toBe(1920)
    expect(media.watching()).toContain('(resolution: 2dppx)')
    expect(media.watching()).not.toContain('(resolution: 1dppx)')
  })

  it('should stop when the reader asks for less motion while it falls, and start again when they no longer do', () => {
    const media = changingWindow()
    const { request, pending } = drawable()
    render(<Snowfall depth="back" />)
    expect(pending()).toBe(1)
    media.reduceMotion(true)
    expect(screen.queryByTestId('snowfall-back')).toBeNull()
    expect(pending()).toBe(0)
    media.reduceMotion(false)
    expect(screen.getByTestId('snowfall-back')).toBeInTheDocument()
    expect(request).toHaveBeenCalledTimes(2)
    expect(pending()).toBe(1)
  })

  it('should stop and let go of the window when it unmounts', () => {
    motion(false)
    const { request, pending } = drawable()
    const { unmount } = render(<Snowfall depth="back" />)
    unmount()
    expect(pending()).toBe(0)
    hide(true)
    hide(false)
    window.dispatchEvent(new Event('resize'))
    expect(request).toHaveBeenCalledTimes(1)
  })
})

/** A box laid out at `width` × `height` (jsdom lays out nothing), told of its resizes by a ResizeObserver it can trigger. */
function sizedBox(width: number, height: number) {
  const size = { width, height }
  const box = document.createElement('div')
  Object.defineProperty(box, 'clientWidth', { configurable: true, get: () => size.width })
  Object.defineProperty(box, 'clientHeight', { configurable: true, get: () => size.height })
  document.body.append(box)
  const observers: { cb: () => void; targets: Element[]; disconnected: boolean }[] = []
  vi.stubGlobal(
    'ResizeObserver',
    class {
      entry: { cb: () => void; targets: Element[]; disconnected: boolean }
      constructor(cb: () => void) {
        this.entry = { cb, targets: [], disconnected: false }
        observers.push(this.entry)
      }
      observe(target: Element) {
        this.entry.targets.push(target)
      }
      disconnect() {
        this.entry.disconnected = true
      }
    }
  )
  return {
    box,
    observers,
    resize: (w: number, h: number) => {
      size.width = w
      size.height = h
      act(() => observers.filter((o) => !o.disconnected && o.targets.includes(box)).forEach((o) => o.cb()))
    }
  }
}

describe('when the snow keeps to its parent', () => {
  it('should size its sheet to the layout box of its parent, whatever the window, and mark the canvas', () => {
    motion(false)
    drawable()
    vi.stubGlobal('devicePixelRatio', 1)
    vi.stubGlobal('innerWidth', 1280)
    vi.stubGlobal('innerHeight', 720)
    const { box } = sizedBox(1740, 1000)
    render(<Snowfall depth="back" area="parent" />, { container: box })
    const canvas = screen.getByTestId<HTMLCanvasElement>('snowfall-back')
    expect([canvas.width, canvas.height]).toEqual([1740, 1000])
    expect([canvas.style.width, canvas.style.height]).toEqual(['1740px', '1000px'])
    expect(canvas).toHaveAttribute('data-area', 'parent')
  })

  it('should draw a parent drawn scaled at the pixels the screen shows of it, within each layer cap', () => {
    motion(false)
    drawable()
    vi.stubGlobal('devicePixelRatio', 1)
    const { box } = sizedBox(1740, 1000)
    box.getBoundingClientRect = () => ({ width: 3480, height: 2000 }) as DOMRect
    render(
      <>
        <Snowfall depth="back" area="parent" />
        <Snowfall depth="front" area="parent" />
      </>,
      { container: box }
    )
    const back = screen.getByTestId<HTMLCanvasElement>('snowfall-back')
    const front = screen.getByTestId<HTMLCanvasElement>('snowfall-front')
    expect([back.width, back.height]).toEqual([2610, 1500])
    expect([back.style.width, back.style.height]).toEqual(['1740px', '1000px'])
    expect([front.width, front.height]).toEqual([1740, 1000])
  })

  it('should follow a resize of the parent and let go of it when it unmounts', () => {
    motion(false)
    drawable()
    vi.stubGlobal('devicePixelRatio', 1)
    const { box, observers, resize } = sizedBox(1740, 1000)
    const { unmount } = render(<Snowfall depth="front" area="parent" />, { container: box })
    const canvas = screen.getByTestId<HTMLCanvasElement>('snowfall-front')
    resize(1160, 667)
    expect([canvas.width, canvas.height]).toEqual([1160, 667])
    unmount()
    expect(observers.every((o) => o.disconnected)).toBe(true)
  })
})

describe('when the Snowfall is rendered on the server and hydrated', () => {
  async function hydrate(reduceOnClient: boolean) {
    // The server has no window: it never knows the reader's preference.
    motion(false)
    const html = renderToString(<Snowfall depth="back" />)
    const container = document.createElement('div')
    container.innerHTML = html
    document.body.appendChild(container)
    motion(reduceOnClient)
    const errors = vi.fn()
    let root: ReturnType<typeof hydrateRoot> | undefined
    await act(async () => {
      root = hydrateRoot(container, <Snowfall depth="back" />, { onRecoverableError: errors })
    })
    const done = () => {
      act(() => root?.unmount())
      container.remove()
    }
    return { html, container, errors, done }
  }

  it('should hydrate a reduced-motion reader without a mismatch, and draw no snow', async () => {
    const { html, container, errors, done } = await hydrate(true)
    expect(html).not.toContain('<canvas')
    expect(errors).not.toHaveBeenCalled()
    expect(container.querySelector('canvas')).toBeNull()
    done()
  })

  it('should hydrate the same and start the snow once mounted when motion is allowed', async () => {
    const { request, pending } = drawable()
    const { container, errors, done } = await hydrate(false)
    expect(errors).not.toHaveBeenCalled()
    expect(container.querySelector('canvas[data-depth="back"]')).not.toBeNull()
    expect(request).toHaveBeenCalledTimes(1)
    done()
    expect(pending()).toBe(0)
  })
})
