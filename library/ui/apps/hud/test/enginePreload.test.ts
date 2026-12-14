// DOMAIN: the engine download started while the launch gate holds the boot (features/engine/EngineHost
// preloadEngine, called from App.tsx). It may fetch the wasm and nothing else: the gate's promise is
// that nothing boots and no gated value reaches the engine before the user answers.

import { describe, expect, it, vi } from 'vitest'

vi.mock('@hud-host', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  engineLaunch: () => ({ options: { systemScene: 'https://example.com/evil' }, engineDir: 'https://cdn.example/v1/engine' })
}))

const { preloadEngine } = await import('../features/engine/EngineHost')

describe('preloadEngine', () => {
  it('does nothing on a page whose host set the boot config itself', () => {
    window.__bevyBootConfig = {} as Window['__bevyBootConfig']
    preloadEngine()
    delete window.__bevyBootConfig
    expect(document.head.querySelector('link')).toBeNull()
  })

  it('asks for the engine wasm once, as a fetch the engine loader takes over, and boots nothing', () => {
    preloadEngine()
    preloadEngine()

    const links = [...document.head.querySelectorAll('link')]
    expect(links).toHaveLength(1)
    const [link] = links
    expect(link.getAttribute('rel')).toBe('preload')
    expect(link.getAttribute('as')).toBe('fetch')
    // the mode of engine.js's fetch(): a preload in another mode is not taken, and the wasm downloads twice
    expect(link.getAttribute('crossorigin')).toBe('anonymous')
    expect(link.href).toBe('https://cdn.example/v1/engine/pkg/webgpu_build_bg.wasm')

    // no boot module, no media libs, and none of the launch's values handed to the page
    expect(document.querySelector('script')).toBeNull()
    expect(window.__bevyBootConfig).toBeUndefined()
    expect(window.PUBLIC_URL).toBeUndefined()
  })
})
