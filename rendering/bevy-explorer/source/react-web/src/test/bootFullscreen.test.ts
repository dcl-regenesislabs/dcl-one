// DOMAIN: the engine page's F11 fullscreen (deploy/web/engine/boot.js). The HUD is DOM beside the
// engine's canvas (EngineHost), so the element that goes fullscreen has to hold both: a fullscreen
// canvas shows the canvas alone and every HUD panel disappears with the rest of the page. F11 puts
// the page itself (the root element) in fullscreen and a second press leaves it. boot.js is imported
// as the page does, over a stand-in for the engine.

import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
// boot.js reads window.__serviceUrl as it is evaluated: the host defines it there
import '../lib/baseDomain'

vi.mock('../../../deploy/web/engine/engine.js', () => ({
  initEngine: () => Promise.resolve(),
  // the engine never gets further than its boot: only the page's F11 handling is under test
  prepareRender: () => new Promise(() => undefined),
  start: vi.fn(),
  applyOptionsToUrlParams: vi.fn(),
  engine_home_scene: vi.fn(),
  engine_terms_accepted: vi.fn(),
  engine_crash_event: vi.fn(() => null),
  engine_set_pulse_certificate_hash: vi.fn(),
  engine_set_perf_stream: vi.fn(),
  engine_perf_take: vi.fn(),
  engine_set_scene_loop_mode: vi.fn()
}))

const realError = console.error
let canvas: HTMLCanvasElement
let hud: HTMLElement
/** The elements `requestFullscreen` was called on, in order. */
const requested: Element[] = []
const exitFullscreen = vi.fn(() => Promise.resolve())
/** What the browser reports as the fullscreen element. */
let fullscreenElement: Element | null = null

beforeAll(async () => {
  // before the import: the crash watchdog's interval starts as boot.js is evaluated
  vi.useFakeTimers()
  // jsdom has no Fullscreen API: a stand-in that records what asked and makes it the fullscreen element
  Object.defineProperty(Element.prototype, 'requestFullscreen', {
    configurable: true,
    value(this: Element) {
      requested.push(this)
      fullscreenElement = this
      return Promise.resolve()
    }
  })
  Object.defineProperty(document, 'fullscreenElement', { configurable: true, get: () => fullscreenElement })
  Object.defineProperty(document, 'exitFullscreen', { configurable: true, value: exitFullscreen })
  // the page as EngineHost lays it out: the canvas in its parent, the HUD's root beside it
  canvas = document.createElement('canvas')
  canvas.id = 'mygame-canvas'
  const parent = document.createElement('div')
  parent.id = 'canvas-parent'
  parent.append(canvas)
  hud = document.createElement('div')
  hud.id = 'root'
  document.body.append(parent, hud)
  // @ts-expect-error TS7016: plain JS served as is by the engine page, so it has no declarations
  await import('../../../deploy/web/engine/boot.js')
})

afterAll(() => {
  console.error = realError
  vi.useRealTimers()
  canvas.parentElement?.remove()
  hud.remove()
  delete (Element.prototype as { requestFullscreen?: unknown }).requestFullscreen
  delete (document as { fullscreenElement?: unknown }).fullscreenElement
  delete (document as { exitFullscreen?: unknown }).exitFullscreen
})

beforeEach(() => {
  requested.length = 0
  fullscreenElement = null
  exitFullscreen.mockClear()
})

afterEach(() => {
  fullscreenElement = null
})

/** A key pressed on the page; whether the page kept the browser's own handling of it from running. */
function press(key: string, code = key): boolean {
  const event = new KeyboardEvent('keydown', { key, code, bubbles: true, cancelable: true })
  window.dispatchEvent(event)
  return event.defaultPrevented
}

describe('F11', () => {
  it('puts the page in fullscreen, not the canvas alone, so the HUD stays on screen', () => {
    press('F11')
    expect(requested).toEqual([document.documentElement])
  })

  it('is taken from the page: the browser does not also toggle its own fullscreen', () => {
    expect(press('F11')).toBe(true)
  })

  it('answers the F11 code when the layout reports another key', () => {
    press('Unidentified', 'F11')
    expect(requested).toEqual([document.documentElement])
  })

  it('is not forwarded to the engine: its clone would bubble back and press F11 a second time', () => {
    const heard: string[] = []
    const listen = (e: Event) => heard.push((e as KeyboardEvent).code)
    canvas.addEventListener('keydown', listen)
    press('F11')
    canvas.removeEventListener('keydown', listen)
    expect(heard).toEqual([])
  })

  it('is not forwarded when a remapped key reports F11 as its key only', () => {
    const heard: string[] = []
    const listen = (e: Event) => heard.push((e as KeyboardEvent).key)
    canvas.addEventListener('keydown', listen)
    press('F11', 'Unidentified')
    canvas.removeEventListener('keydown', listen)
    expect(heard).toEqual([])
    expect(requested).toEqual([document.documentElement])
  })

  it('handles a refused request or exit itself: the page records an unhandled rejection as an engine error', () => {
    // what the browser returns when it refuses: a promise whose rejection must have a handler
    const refusedRequest = { catch: vi.fn() }
    const request = vi.spyOn(document.documentElement, 'requestFullscreen').mockReturnValue(refusedRequest as unknown as Promise<void>)
    try {
      press('F11')
      expect(refusedRequest.catch).toHaveBeenCalledWith(expect.any(Function))
    } finally {
      request.mockRestore()
    }

    const refusedExit = { catch: vi.fn() }
    exitFullscreen.mockReturnValueOnce(refusedExit as unknown as Promise<void>)
    fullscreenElement = document.documentElement
    press('F11')
    expect(refusedExit.catch).toHaveBeenCalledWith(expect.any(Function))
  })

  it('leaves fullscreen on the next press', () => {
    press('F11')
    expect(exitFullscreen).not.toHaveBeenCalled()
    press('F11')
    expect(exitFullscreen).toHaveBeenCalledTimes(1)
    expect(requested).toHaveLength(1)
  })

  it('is the only key that changes fullscreen', () => {
    for (const key of ['F10', 'F12', 'Escape', 'f']) press(key)
    expect(requested).toEqual([])
    expect(exitFullscreen).not.toHaveBeenCalled()
  })
})
