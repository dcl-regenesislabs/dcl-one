// DOMAIN: the engine download the HUD starts while the launch gate holds the boot (preloadEngine in
// the shared EngineHost), as far as it depends on this host and on the engine's own loader. The
// preload is only safe, and only useful, while two things hold: no entry param moves the address
// this host gives it, and the engine's loader asks for the very same file.

import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, it } from 'vitest'
import { ENGINE_WASM_PATH } from '@hud/features/engine/EngineHost'

// before the host's modules are evaluated: they read the entry url as they load
const HOSTILE = 'engineDir=https://evil.example/engine&baseDomain=evil.example&systemScene=https://evil.example/scene&contentServer=https://evil.example'
history.replaceState(null, '', `/app.html?${HOSTILE}`)
const { engineLaunch } = await import('../lib/engineLaunch')

describe('the engine preload on this host', () => {
  it('gets the same engine dir on this origin whatever the entry url says', () => {
    const { engineDir } = engineLaunch(new URLSearchParams(HOSTILE))
    expect(engineDir).toBe(engineLaunch(new URLSearchParams()).engineDir)
    expect(new URL(engineDir).origin).toBe(location.origin)
    expect(new URL(engineDir).pathname).toBe('/engine')
  })

  it('names the wasm as the engine loader does, or the preload is wasted and the wasm downloads twice', () => {
    const loader = readFileSync(resolve(process.cwd(), '../deploy/web/engine/engine.js'), 'utf8')
    expect(loader).toContain('const wasmUrl = `${publicUrl}/' + ENGINE_WASM_PATH + '`;')
  })
})
