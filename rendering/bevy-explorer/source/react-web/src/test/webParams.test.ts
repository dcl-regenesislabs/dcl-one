// DOMAIN: the engine's web param table as the HUD consumes it (lib/webParams.ts) — the boot config
// is filled from it — and this front-end's launch gate over those params (lib/launchGate.ts).

import { afterEach, describe, expect, it, vi } from 'vitest'
import { SERVICES, WEB_PARAMS } from '@explorer-core/engine/generated'
import { launchOptionsFromUrl, webParam } from '@explorer-core/lib/webParams'
import { untrustedLaunchParams } from '../lib/launchGate'
import { normaliseServiceUrl } from '../lib/baseDomain'
import { leave, visit } from './entryUrl'

describe('launchOptionsFromUrl', () => {
  it('reads every launch param, flags by presence, strings verbatim, absent = undefined', () => {
    const q = new URLSearchParams(
      '?preview&portables=a;b&editor&logFps=true&gpuBytesPerFrame=500000&contentServer=https://peer.decentraland.org/content'
    )
    const opts = launchOptionsFromUrl(q)
    // editor is the creator-hub front-end's to set (delivery `host`), never a link's
    expect('editor' in opts).toBe(false)
    expect(opts.preview).toBe(true)
    expect(opts.portables).toBe('a;b')
    expect(opts.imposterSource).toBeUndefined()
    // typed kinds arrive as the engine's type; an unparseable number stays a string for the engine to reject
    expect(opts.logFps).toBe(true)
    expect(opts.gpuBytesPerFrame).toBe(500000)
    expect(opts.contentServer).toBe('https://peer.decentraland.org/content')
    expect(launchOptionsFromUrl(new URLSearchParams('?gpuBytesPerFrame=lots')).gpuBytesPerFrame).toBe('lots')
    // only launch-delivered params: the picker's realm/position and the host-side baseDomain stay out
    for (const name of Object.keys(opts)) expect(webParam(name).delivery).toBe('launch')
    expect(Object.keys(opts).sort()).toEqual(
      WEB_PARAMS.filter((p) => p.delivery === 'launch')
        .map((p) => p.name)
        .sort()
    )
  })
})

describe('the autopilot flag', () => {
  it('is a launch flag, set by its presence in any spelling the shell hands on', () => {
    expect(webParam('autopilot')).toMatchObject({ kind: 'flag', delivery: 'launch' })
    for (const search of ['?autopilot', '?autopilot=', '?autopilot=true']) {
      expect(launchOptionsFromUrl(new URLSearchParams(search)).autopilot).toBe(true)
    }
    expect(launchOptionsFromUrl(new URLSearchParams('?realm=x')).autopilot).toBe(false)
  })

  it('is left out altogether, not sent as false, when the page omits it', () => {
    for (const search of ['?autopilot', '?realm=x', '']) {
      const opts = launchOptionsFromUrl(new URLSearchParams(search), ['autopilot'])
      expect('autopilot' in opts).toBe(false)
      expect(Object.keys(opts)).toEqual(Object.keys(launchOptionsFromUrl(new URLSearchParams(search))).filter((name) => name !== 'autopilot'))
    }
  })
})

describe('normaliseServiceUrl', () => {
  const catalyst = SERVICES.find((s) => s.name === 'catalyst')!
  const socialRpc = SERVICES.find((s) => s.name === 'socialRpc')!
  const pulse = SERVICES.find((s) => s.name === 'pulseServer')!

  it('yields a base url the engine accepts: scheme + host + path, no trailing slash', () => {
    expect(normaliseServiceUrl(catalyst, ' https://peer.example/ ')).toBe('https://peer.example')
    expect(normaliseServiceUrl(catalyst, 'http://127.0.0.1:8799/content/')).toBe('http://127.0.0.1:8799/content')
    expect(normaliseServiceUrl(socialRpc, 'ws://localhost:9000')).toBe('ws://localhost:9000')
  })

  it("drops a bare trailing ? or # — empty to URL.search/hash, a query/fragment to the engine's parser", () => {
    expect(normaliseServiceUrl(catalyst, 'http://127.0.0.1:8799/?')).toBe('http://127.0.0.1:8799')
    expect(normaliseServiceUrl(catalyst, 'http://127.0.0.1:8799/#')).toBe('http://127.0.0.1:8799')
    expect(normaliseServiceUrl(catalyst, 'http://127.0.0.1:8799?#')).toBe('http://127.0.0.1:8799')
  })

  it('takes an authority service as host or host:port, nothing else', () => {
    expect(normaliseServiceUrl(pulse, 'Pulse-Server.decentraland.zone:7777')).toBe('pulse-server.decentraland.zone:7777')
    expect(normaliseServiceUrl(pulse, ' 127.0.0.1 ')).toBe('127.0.0.1')
    expect(normaliseServiceUrl(pulse, '127.0.0.1:80')).toBe('127.0.0.1:80')
    expect(normaliseServiceUrl(pulse, 'https://pulse.example')).toBeNull()
    expect(normaliseServiceUrl(pulse, 'pulse.example:7777/x')).toBeNull()
    expect(normaliseServiceUrl(pulse, 'pulse.example:99999')).toBeNull()
    expect(normaliseServiceUrl(pulse, '')).toBeNull()
  })

  it('is null for anything else, so both sides fall back to the composed default', () => {
    expect(normaliseServiceUrl(catalyst, null)).toBeNull()
    expect(normaliseServiceUrl(catalyst, 'localhost:3000')).toBeNull()
    expect(normaliseServiceUrl(catalyst, 'wss://peer.example')).toBeNull()
    expect(normaliseServiceUrl(socialRpc, 'https://social.example')).toBeNull()
    expect(normaliseServiceUrl(catalyst, 'https://places.example/?x=1')).toBeNull()
    expect(normaliseServiceUrl(catalyst, 'https://places.example/#top')).toBeNull()
  })
})

describe('untrustedLaunchParams', () => {
  it('is empty on a plain entry url', () => {
    expect(untrustedLaunchParams({ native: false })).toEqual([])
  })

  it('gates a content server outside decentraland.org/.zone', () => {
    window.history.replaceState(null, '', '/?contentServer=https://peer.decentraland.zone/content')
    try {
      expect(untrustedLaunchParams({ native: false })).toEqual([])
    } finally {
      window.history.replaceState(null, '', '/?contentServer=http://localhost:8000/content')
    }
    try {
      const [p] = untrustedLaunchParams({ native: false })
      expect(p.name).toBe('contentServer')
      expect(p.warning).toMatch(/Fetches every scene/)
    } finally {
      window.history.replaceState(null, '', '/')
    }
  })

  it('gates a Bevy variants service outside decentraland.org/.zone', () => {
    window.history.replaceState(null, '', '/?bevyVariants=https://abgen.decentraland.zone')
    try {
      expect(untrustedLaunchParams({ native: false })).toEqual([])
    } finally {
      // `off` only turns the default service off: nothing to warn about
      window.history.replaceState(null, '', '/?bevyVariants=off')
    }
    try {
      expect(untrustedLaunchParams({ native: false })).toEqual([])
    } finally {
      window.history.replaceState(null, '', '/?bevyVariants=http://localhost:5147')
    }
    try {
      const [p, ...rest] = untrustedLaunchParams({ native: false })
      expect(rest).toEqual([])
      expect(p.name).toBe('bevyVariants')
      expect(p.warning).toMatch(/textures and models/)
    } finally {
      window.history.replaceState(null, '', '/')
    }
  })

  it('gates a per-service url override outside decentraland.org/.zone, native exempt', () => {
    window.history.replaceState(null, '', '/?places=https://places.decentraland.zone&catalyst=http://localhost:3000')
    try {
      const [p, ...rest] = untrustedLaunchParams({ native: false })
      expect(rest).toEqual([])
      expect(p.name).toBe('catalyst')
      expect(p.warning).toMatch(/"catalyst" backend service/)
      expect(untrustedLaunchParams({ native: true })).toEqual([])
    } finally {
      window.history.replaceState(null, '', '/')
    }
  })

  it('gates a pulse certificate pin whatever its value, native exempt', () => {
    window.history.replaceState(null, '', '/?pulseServer=pulse-server.decentraland.zone&pulseCertificateHash=' + 'ab'.repeat(32))
    try {
      const [p, ...rest] = untrustedLaunchParams({ native: false })
      expect(rest).toEqual([])
      expect(p.name).toBe('pulseCertificateHash')
      expect(p.warning).toMatch(/self-signed certificate/)
      expect(untrustedLaunchParams({ native: true })).toEqual([])
    } finally {
      window.history.replaceState(null, '', '/')
    }
  })

  it('gates an authority service by its host like the rest', () => {
    window.history.replaceState(null, '', '/?pulseServer=pulse-server.decentraland.zone:7777')
    try {
      expect(untrustedLaunchParams({ native: false })).toEqual([])
    } finally {
      window.history.replaceState(null, '', '/?pulseServer=pulse.example')
    }
    try {
      const [p, ...rest] = untrustedLaunchParams({ native: false })
      expect(rest).toEqual([])
      expect(p.name).toBe('pulseServer')
      expect(p.value).toBe('pulse.example')
    } finally {
      window.history.replaceState(null, '', '/')
    }
  })

  it('has nothing to ask about the benchmark switches: off loopback the page ignores them (lib/bootMode.ts)', () => {
    window.history.replaceState(null, '', '/?autopilot=&perfStream=/__perf/change_build&perfCsv')
    try {
      // no gate, whichever page this is and whether or not it is native
      expect(untrustedLaunchParams({ native: false })).toEqual([])
      expect(untrustedLaunchParams({ native: true })).toEqual([])
    } finally {
      window.history.replaceState(null, '', '/')
    }
    visit('https://decentraland.org/?autopilot=&perfStream=/__perf/change_build&perfCsv')
    try {
      expect(untrustedLaunchParams({ native: false })).toEqual([])
    } finally {
      leave()
    }
  })

  it('does not gate a service override the HUD discards (nothing to approve)', () => {
    window.history.replaceState(null, '', '/?catalyst=localhost:3000&places=https://x.example/?q=1')
    try {
      expect(untrustedLaunchParams({ native: false })).toEqual([])
    } finally {
      window.history.replaceState(null, '', '/')
    }
  })

  it('reports an unrecognised system scene with the gate copy', () => {
    window.history.replaceState(null, '', '/?systemScene=https://example.com/evil')
    try {
      const [p, ...rest] = untrustedLaunchParams({ native: false })
      expect(rest).toEqual([])
      expect(p.name).toBe('systemScene')
      expect(p.value).toBe('https://example.com/evil')
      expect(p.warning).toMatch(/Replaces the Explorer/)
    } finally {
      window.history.replaceState(null, '', '/')
    }
  })
})

describe('the default portables', () => {
  afterEach(() => {
    vi.unstubAllEnvs()
  })

  it('is the movement scene the package ships, beside its bridge scene, unless the link names its own', async () => {
    vi.stubEnv('PROD', true)
    vi.resetModules()
    const { engineLaunch, MOVEMENT_SCENE } = await import('../lib/engineLaunch')
    const { SYSTEM_SCENE } = await import('../lib/systemScene')
    expect(MOVEMENT_SCENE).toBe(SYSTEM_SCENE.replace(/bridge-scene\/static\/BevyExplorerUI$/, 'movement-scene/static/MovementScene'))
    // the host's own set goes apart from a link's; no link names the host's set
    expect(engineLaunch(new URLSearchParams('')).options).toMatchObject({ portables: undefined, bundledPortables: MOVEMENT_SCENE })
    expect(engineLaunch(new URLSearchParams('?portables=a;b')).options.portables).toBe('a;b')
    expect(engineLaunch(new URLSearchParams('?bundledPortables=a')).options.bundledPortables).toBe(MOVEMENT_SCENE)
    // an empty value runs no portable at all
    expect(engineLaunch(new URLSearchParams('?portables=')).options.portables).toBe('')
  })

  it("is left to the engine on the dev server, which has no export: the scene's world", async () => {
    vi.resetModules()
    const { engineLaunch, MOVEMENT_SCENE } = await import('../lib/engineLaunch')
    expect(MOVEMENT_SCENE).toBeUndefined()
    expect(engineLaunch(new URLSearchParams('')).options).toMatchObject({ portables: undefined, bundledPortables: undefined })
  })

  // The engine pins its own worlds only while their services are this page's: a link that points
  // the worlds server, the feature flags service, the base domain or the gateway elsewhere gets
  // them as the player's portables. The url sync's write-back of this page's own url is no link's.
  it('tells the engine when the link chose the services that resolve its own worlds', async () => {
    const launched = async (search: string) => {
      window.history.replaceState(null, '', '/' + search)
      vi.resetModules()
      const { engineLaunch } = await import('../lib/engineLaunch')
      const { derivedServiceUrl } = await import('../lib/baseDomain')
      return { options: engineLaunch(new URLSearchParams(search)).options, derivedServiceUrl }
    }
    try {
      const { options, derivedServiceUrl } = await launched('')
      expect(options.linkServices).toBeUndefined()
      for (const name of ['worldsServer', 'featureFlags']) {
        expect((await launched(`?${name}=https://elsewhere.example`)).options.linkServices).toBe(true)
        expect((await launched(`?${name}=${derivedServiceUrl(name)}`)).options.linkServices).toBeUndefined()
      }
      expect((await launched('?baseDomain=elsewhere.example')).options.linkServices).toBe(true)
      expect((await launched('?places=https://elsewhere.example')).options.linkServices).toBeUndefined()
    } finally {
      window.history.replaceState(null, '', '/')
    }
  })
})
