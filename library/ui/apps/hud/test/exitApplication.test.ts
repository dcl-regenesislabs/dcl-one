import { afterEach, describe, expect, it, vi } from 'vitest'

let native = false
vi.mock('@hud-host', async (importOriginal) => ({ ...(await importOriginal<object>()), isNativeHud: () => native, exitUrl: () => 'https://example.com/exit' }))

const { exitApplication } = await import('../features/gate/exitApplication')

afterEach(() => {
  native = false
  delete (window as { cef?: unknown }).cef
  vi.restoreAllMocks()
})

describe('exitApplication', () => {
  it('asks the engine itself to quit on the desktop, session or not, and does not navigate', () => {
    native = true
    const emit = vi.fn()
    ;(window as { cef?: unknown }).cef = { emit, listen: vi.fn() }
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    const close = vi.spyOn(window, 'close').mockImplementation(() => undefined)
    exitApplication()
    expect(emit.mock.calls).toEqual([[{ to: 'engine', kind: 'quit' }]])
    expect(warn).not.toHaveBeenCalled()
    expect(close).not.toHaveBeenCalled()
  })

  it('does nothing on the desktop with no engine transport', () => {
    native = true
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    const close = vi.spyOn(window, 'close').mockImplementation(() => undefined)
    exitApplication()
    expect(warn).toHaveBeenCalledOnce()
    expect(close).not.toHaveBeenCalled()
  })
})
