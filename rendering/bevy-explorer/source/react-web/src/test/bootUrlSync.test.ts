// DOMAIN: the engine page's url sync (deploy/web/engine/boot.js set_url_params): the engine echoes
// its live launch options, and the page drops the values that are only its host's defaults, so the
// address bar keeps the entry url's own params. The host's default portables (the movement scene
// its package ships) is one of them. boot.js is imported as the page does, over a stand-in for the
// engine, with a boot config like the HUD's and an entry url with no ?portables=.

import { beforeAll, describe, expect, it, vi } from 'vitest'
// boot.js reads window.__serviceUrl as it is evaluated: the host defines it there
import '../lib/baseDomain'

const synced = vi.hoisted(() => [] as Record<string, unknown>[])

vi.mock('../../../deploy/web/engine/engine.js', () => ({
  initEngine: () => Promise.resolve(),
  prepareRender: () => new Promise(() => undefined),
  start: vi.fn(),
  applyOptionsToUrlParams: (_params: URLSearchParams, options: Record<string, unknown>) => synced.push(options),
  engine_home_scene: vi.fn(),
  engine_terms_accepted: vi.fn(),
  engine_crash_event: vi.fn(() => null),
  engine_set_pulse_certificate_hash: vi.fn(),
  engine_set_perf_stream: vi.fn(),
  engine_perf_take: vi.fn(),
  engine_set_scene_loop_mode: vi.fn()
}))

const MOVEMENT_SCENE = 'https://cdn.example/web/1.0.0/movement-scene/static/MovementScene'

beforeAll(async () => {
  vi.useFakeTimers()
  ;(window as { __bevyBootConfig?: object }).__bevyBootConfig = { systemScene: 'https://cdn.example/bridge', portables: MOVEMENT_SCENE }
  // @ts-expect-error TS7016: plain JS served as is by the engine page, so it has no declarations
  await import('../../../deploy/web/engine/boot.js')
})

/** What the page writes to its url for the options the engine echoes. */
function sync(options: Record<string, unknown>): Record<string, unknown> {
  synced.length = 0
  ;(window as unknown as { set_url_params: (json: string) => void }).set_url_params(JSON.stringify(options))
  expect(synced).toHaveLength(1)
  return synced[0]!
}

describe('the url sync', () => {
  it("drops the host's default portables, as it drops its default ui scene", () => {
    expect(sync({ portables: MOVEMENT_SCENE, systemScene: 'https://cdn.example/bridge' })).toMatchObject({ portables: null, systemScene: null })
  })

  it('keeps portables other than the default', () => {
    expect(sync({ portables: `${MOVEMENT_SCENE};globalpx.dcl.eth` }).portables).toBe(`${MOVEMENT_SCENE};globalpx.dcl.eth`)
    expect(sync({ portables: 'movecontroller.dcl.eth' }).portables).toBe('movecontroller.dcl.eth')
  })
})
