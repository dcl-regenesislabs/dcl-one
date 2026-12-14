// DOMAIN: the engine's way out of fullscreen (deploy/web/engine/boot.js __bevyExitFullscreen). With the bound keys
// locked in fullscreen the browser no longer leaves it on Escape, so the engine asks when the player's Cancel found
// the cursor free and nothing to close: inside the web shell the shell leaves it, since it holds the lock; a page of
// its own leaves it itself. boot.js is imported as the page does, over a stand-in for the engine.

import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest'
// boot.js reads window.__serviceUrl as it is evaluated: the host defines it there
import '../lib/baseDomain'

vi.mock('../../../deploy/web/engine/engine.js', () => ({
  initEngine: () => Promise.resolve(),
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

type ExitFullscreen = () => void
const exit = (): void => (window as unknown as { __bevyExitFullscreen: ExitFullscreen }).__bevyExitFullscreen()

beforeAll(async () => {
  // before the import: the crash watchdog's interval starts as boot.js is evaluated
  vi.useFakeTimers()
  // @ts-expect-error TS7016: plain JS served as is by the engine page, so it has no declarations
  await import('../../../deploy/web/engine/boot.js')
})

afterAll(() => {
  vi.useRealTimers()
})

afterEach(() => {
  vi.restoreAllMocks()
  // jsdom has no fullscreen: the tests define it
  Reflect.deleteProperty(document, 'fullscreenElement')
  Reflect.deleteProperty(document, 'exitFullscreen')
  Reflect.deleteProperty(window, '__hudTakesCancel')
})

/** The page fullscreen or not; returns its exitFullscreen. */
function fullscreen(on: boolean): ReturnType<typeof vi.fn> {
  const leave = vi.fn(() => Promise.resolve())
  Object.defineProperty(document, 'fullscreenElement', { configurable: true, value: on ? document.body : null })
  Object.defineProperty(document, 'exitFullscreen', { configurable: true, value: leave })
  return leave
}

describe('the engine’s way out of fullscreen', () => {
  it('does nothing outside fullscreen', () => {
    const leave = fullscreen(false)
    const post = vi.spyOn(window, 'postMessage')
    exit()
    expect(leave).not.toHaveBeenCalled()
    expect(post).not.toHaveBeenCalled()
  })

  it('stays while the HUD says the Cancel closes a surface of its own that holds no input (the debug panel)', () => {
    const leave = fullscreen(true)
    const post = vi.spyOn(window, 'postMessage')
    Object.assign(window, { __hudTakesCancel: () => true })
    exit()
    expect(leave).not.toHaveBeenCalled()
    expect(post).not.toHaveBeenCalled()
  })

  it('leaves fullscreen itself on a page of its own', () => {
    const leave = fullscreen(true)
    exit()
    expect(leave).toHaveBeenCalledTimes(1)
  })

  it('asks the web shell, which holds the keyboard lock, from inside its frame', () => {
    const leave = fullscreen(true)
    const shell = { postMessage: vi.fn() }
    vi.spyOn(window, 'parent', 'get').mockReturnValue(shell as unknown as Window)
    exit()
    expect(shell.postMessage).toHaveBeenCalledWith({ type: 'bevy-shell:exit-fullscreen' }, location.origin)
    expect(leave).not.toHaveBeenCalled()
  })
})
