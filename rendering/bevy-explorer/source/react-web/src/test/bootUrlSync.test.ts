// DOMAIN: the engine page's url sync (deploy/web/engine/boot.js set_url_params): the engine echoes
// its live launch options, and the page drops the values that are only its host's defaults, so the
// address bar keeps the entry url's own params. The portables the host ships (the movement scene
// its package ships) go as `bundledPortables`, which no url carries. boot.js is imported as the
// page does, over a stand-in for the engine, with a boot config like the HUD's and an entry url
// with no ?portables=; a link's own ?portables= is imported again under its entry url.

import { beforeAll, describe, expect, it, vi } from 'vitest'
// boot.js reads window.__serviceUrl as it is evaluated: the host defines it there
import '../lib/baseDomain'

const synced = vi.hoisted(() => [] as Record<string, unknown>[])

vi.mock('../../../deploy/web/engine/engine.js', () => ({
  initEngine: () => Promise.resolve(),
  prepareRender: () => new Promise(() => undefined),
  start: vi.fn(),
  // as engine.js writes them: a value set, an absent or empty one deleted
  applyOptionsToUrlParams: (params: URLSearchParams, options: Record<string, unknown>) => {
    synced.push(options)
    for (const [name, value] of Object.entries(options)) {
      if (value == null || value === false || value === '') params.delete(name)
      else params.set(name, String(value))
    }
  },
  engine_home_scene: vi.fn(),
  engine_terms_accepted: vi.fn(),
  engine_crash_event: vi.fn(() => null),
  engine_set_pulse_certificate_hash: vi.fn(),
  engine_set_perf_stream: vi.fn(),
  engine_perf_take: vi.fn(),
  engine_set_scene_loop_mode: vi.fn()
}))

const MOVEMENT_SCENE = 'https://cdn.example/web/1.0.0/movement-scene/static/MovementScene'

/** Loads boot.js as a page entered at `search` does. */
async function boot(search: string): Promise<void> {
  window.history.replaceState(null, '', '/' + search)
  vi.resetModules()
  // @ts-expect-error TS7016: plain JS served as is by the engine page, so it has no declarations
  await import('../../../deploy/web/engine/boot.js')
}

beforeAll(async () => {
  vi.useFakeTimers()
  ;(window as { __bevyBootConfig?: object }).__bevyBootConfig = { systemScene: 'https://cdn.example/bridge', bundledPortables: MOVEMENT_SCENE }
  await boot('')
})

/** What the page writes to its url for the options the engine echoes. */
function sync(options: Record<string, unknown>): Record<string, unknown> {
  synced.length = 0
  ;(window as unknown as { set_url_params: (json: string) => void }).set_url_params(JSON.stringify(options))
  expect(synced).toHaveLength(1)
  return synced[0]!
}

/** The page's url after a sync of `options`. */
function syncedUrl(options: Record<string, unknown>): URLSearchParams {
  sync(options)
  return new URLSearchParams(window.location.search)
}

describe('the url sync', () => {
  // The host's own options (the set it ships, whether the link chose the services) are its calls
  // for each load, whatever the engine echoes; the default ui scene is the page's to drop.
  it("never writes the host's own options, and drops its default ui scene", () => {
    const url = syncedUrl({ bundledPortables: MOVEMENT_SCENE, linkServices: true, systemScene: 'https://cdn.example/bridge' })
    expect([url.has('bundledPortables'), url.has('linkServices'), url.has('systemScene')]).toEqual([false, false, false])
  })

  it('keeps the portables the engine echoes', () => {
    expect(sync({ portables: 'globalpx.dcl.eth' }).portables).toBe('globalpx.dcl.eth')
  })

  // The engine echoes no portables for an empty set or for its own scenes (pinned, as
  // DEFAULT_PORTABLES): the link's value stays, or a reload would run the host's set instead.
  it("keeps a link's own portables, an empty set or the engine's default one too", async () => {
    for (const portables of ['', 'movecontroller.dcl.eth']) {
      await boot(`?portables=${portables}`)
      expect(syncedUrl({ portables: null }).get('portables')).toBe(portables)
    }
  })
})
