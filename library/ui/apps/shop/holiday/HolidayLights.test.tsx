import { act, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { HolidayLights } from './HolidayLights'

afterEach(() => {
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('when the HolidayLights hang under a bar', () => {
  it('should run a string edge to edge, three bulbs a span, hidden from assistive technology', () => {
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1440)
    render(<HolidayLights />)
    const string = screen.getByTestId('holiday-lights')
    expect(string).toHaveAttribute('aria-hidden', 'true')
    expect(string).toHaveAttribute('data-holiday-lights')
    // 1440px is twelve 120px spans of three bulbs each.
    expect(screen.getAllByTestId('holiday-bulb')).toHaveLength(36)
    expect(string.querySelector('svg')).toHaveAttribute('width', '1440')
  })

  it('should twinkle in three groups, each its own svg layer, no two neighbours in the same one', () => {
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(360)
    render(<HolidayLights />)
    const groups = screen.getAllByTestId('holiday-twinkle')
    expect(groups).toHaveLength(3)
    // A fading SVG child is repainted, glow and all, on every frame; a whole <svg> is a box the compositor can fade.
    groups.forEach((g) => expect(g.tagName).toBe('svg'))
    const groupOf = new Map<Element, number>()
    groups.forEach((g, i) => g.querySelectorAll('[data-testid="holiday-bulb"]').forEach((b) => groupOf.set(b, i)))
    const byX = [...groupOf.keys()].sort((a, b) => parseFloat(a.getAttribute('transform')!.slice(10)) - parseFloat(b.getAttribute('transform')!.slice(10)))
    for (let i = 1; i < byX.length; i++) expect(groupOf.get(byX[i]!)).not.toBe(groupOf.get(byX[i - 1]!))
  })

  it('should draw nothing until it knows its width', () => {
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(0)
    render(<HolidayLights />)
    expect(screen.getByTestId('holiday-lights').querySelector('svg')).toBeNull()
  })

  it('should restring itself as its bar resizes, and stop watching once it is gone', () => {
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(360)
    // jsdom has no ResizeObserver: this one hands the test the callback and what it watches.
    const watched: Element[] = []
    const disconnect = vi.fn()
    let report: ResizeObserverCallback = () => {}
    vi.stubGlobal(
      'ResizeObserver',
      class {
        constructor(cb: ResizeObserverCallback) {
          report = cb
        }
        observe(el: Element) {
          watched.push(el)
        }
        disconnect = disconnect
      }
    )
    const { unmount } = render(<HolidayLights />)
    expect(watched).toEqual([screen.getByTestId('holiday-lights')])
    expect(screen.getAllByTestId('holiday-bulb')).toHaveLength(9)
    act(() => report([{ contentRect: { width: 600 } } as ResizeObserverEntry], {} as ResizeObserver))
    // 600px is five spans.
    expect(screen.getAllByTestId('holiday-bulb')).toHaveLength(15)
    unmount()
    expect(disconnect).toHaveBeenCalledTimes(1)
  })
})
