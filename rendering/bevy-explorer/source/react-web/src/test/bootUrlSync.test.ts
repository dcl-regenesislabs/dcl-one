// DOMAIN: the engine page's url sync (deploy/web/engine/boot.js set_url_params). The engine sends its
// current launch options, and the page writes them into the address bar so that a reload or a
// shared link returns to the same place. An option that only repeats what the host passes on its
// own (__hostDefaultOption: a service url behind the gateway, the node's imposter source) is left
// out, so the url keeps the realm, the position and the overrides a link set, and the comma of a
// position is not encoded. boot.js is imported
// as the page does, over a stand-in for the engine.

import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest'
// boot.js reads window.__serviceUrl as it is evaluated: the host defines it there
import '../lib/baseDomain'

vi.mock('../../../deploy/web/engine/engine.js', () => ({
  initEngine: () => Promise.resolve(),
  // the engine never gets further than its boot: only the page's url sync is under test
  prepareRender: () => new Promise(() => undefined),
  start: vi.fn(),
  // engine.js's own rule: absent, false or empty removes the param
  applyOptionsToUrlParams: (urlParams: URLSearchParams, options: Record<string, string | boolean | null | undefined>) => {
    for (const [name, value] of Object.entries(options)) {
      if (value == null || value === false || value === '') urlParams.delete(name)
      else urlParams.set(name, value === true ? 'true' : String(value))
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

type Page = { set_url_params?: (optionsJson: string) => void; __hostDefaultOption?: (name: string) => string | null }
const page = window as unknown as Page
const realError = console.error

/** What the host passes when the link does not name the option. */
const HOST_DEFAULTS: Record<string, string> = {
  places: 'https://node.example.test/places',
  socialRpc: 'wss://node.example.test/social-rpc',
  imposterSource: 'https://node.example.test/bvimposters'
}

/** The address bar's params after the engine sent `options`. */
function sync(options: Record<string, unknown>): Record<string, string> {
  page.set_url_params!(JSON.stringify(options))
  return Object.fromEntries(new URLSearchParams(window.location.search))
}

beforeAll(async () => {
  // before the import: the crash watchdog's interval starts as boot.js is evaluated
  vi.useFakeTimers()
  // @ts-expect-error TS7016: plain JS served as is by the engine page, so it has no declarations
  await import('../../../deploy/web/engine/boot.js')
})

afterAll(() => {
  console.error = realError
  vi.useRealTimers()
})

afterEach(() => {
  delete page.__hostDefaultOption
  window.history.replaceState(null, '', '/')
})

describe('the url sync', () => {
  it('leaves out an option that repeats the host default, and keeps the realm and the position', () => {
    page.__hostDefaultOption = (name) => HOST_DEFAULTS[name] ?? null
    expect(sync({ realm: 'arca.dcl.eth', position: '4,5', ...HOST_DEFAULTS, catalyst: null })).toEqual({ realm: 'arca.dcl.eth', position: '4,5' })
  })

  it('keeps an override that differs from the host default', () => {
    page.__hostDefaultOption = (name) => HOST_DEFAULTS[name] ?? null
    const places = 'https://places.example.test'
    expect(sync({ realm: 'arca.dcl.eth', position: '4,5', ...HOST_DEFAULTS, places })).toEqual({ realm: 'arca.dcl.eth', position: '4,5', places })
  })

  it('removes a host default that an older link carries', () => {
    page.__hostDefaultOption = (name) => HOST_DEFAULTS[name] ?? null
    window.history.replaceState(null, '', `/?places=${encodeURIComponent(HOST_DEFAULTS.places)}&position=0,0`)
    expect(sync({ realm: 'arca.dcl.eth', position: '4,5', ...HOST_DEFAULTS })).toEqual({ realm: 'arca.dcl.eth', position: '4,5' })
  })

  it('writes the comma of a position as it is', () => {
    sync({ realm: 'arca.dcl.eth', position: '-4,5' })
    expect(window.location.search).toBe('?realm=arca.dcl.eth&position=-4,5')
  })

  it('writes every option when the host names no defaults', () => {
    expect(sync({ realm: 'arca.dcl.eth', position: '4,5', places: HOST_DEFAULTS.places })).toEqual({ realm: 'arca.dcl.eth', position: '4,5', places: HOST_DEFAULTS.places })
  })
})
