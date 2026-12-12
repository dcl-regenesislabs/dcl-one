import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { BASE_PX_PER_PARCEL, type ParcelRect, type SatelliteManifest } from '../features/map/atlas'
import { SatelliteDetail, type DetailView } from '../features/map/satelliteTiles'

const BASE = 'https://gateway.example.test/node/satellite-maps'
const around = (x: number, y: number, half: number): ParcelRect => ({ xMin: x - half, xMax: x + half, yMin: y - half, yMax: y + half })
const view = (rect: ParcelRect, doublings: number): DetailView => ({ rect, pxPerParcel: BASE_PX_PER_PARCEL * 2 ** doublings })
const full = (version: string): SatelliteManifest => new Map(Array.from({ length: 64 }, (_, n) => [`${n % 8},${Math.floor(n / 8)}`, version]))
const centre = view(around(0, 0, 0.5), 0)
const centreUrl = (v: string) => `${BASE}/sections/3%2C3/${v}/3/3%2C3.jpg`

function setup(options: { capacity?: number; loadManifest?: () => Promise<SatelliteManifest | null> } = {}) {
  const requests: { url: string; resolve: () => void; reject: () => void }[] = []
  const decodeTile = (url: string) => new Promise<void>((resolve, reject) => requests.push({ url, resolve, reject }))
  const loadManifest = vi.fn(options.loadManifest ?? (async () => full('v1')))
  const store = new SatelliteDetail({ base: BASE, decodeTile, loadManifest, capacity: options.capacity })
  return { store, requests, loadManifest }
}

describe('SatelliteDetail', () => {
  beforeEach(() => vi.useFakeTimers())
  afterEach(() => {
    vi.useRealTimers()
    vi.unstubAllGlobals()
  })
  const settle = () => vi.advanceTimersByTimeAsync(0)

  it('pauses polling while hidden and resumes only a mounted view', async () => {
    const visibility = vi.spyOn(document, 'visibilityState', 'get')
    const { store, loadManifest } = setup()
    try {
      store.setView(centre)
      await settle()
      visibility.mockReturnValue('hidden')
      document.dispatchEvent(new Event('visibilitychange'))
      await vi.advanceTimersByTimeAsync(120_000)
      expect(loadManifest).toHaveBeenCalledTimes(1)
      visibility.mockReturnValue('visible')
      document.dispatchEvent(new Event('visibilitychange'))
      await settle()
      expect(loadManifest).toHaveBeenCalledTimes(2)
      store.setView(null)
      await vi.advanceTimersByTimeAsync(60_000)
      document.dispatchEvent(new Event('visibilitychange'))
      expect(loadManifest).toHaveBeenCalledTimes(2)
    } finally {
      visibility.mockRestore()
      store.setView(null)
    }
  })

  it('retains the last good imagery across a temporary 404', async () => {
    let available = true
    const { store, requests } = setup({ loadManifest: async () => available ? full('v1') : null })
    store.setView(centre)
    await settle()
    requests[0].resolve()
    available = false
    await vi.advanceTimersByTimeAsync(60_000)
    expect(store.getSnapshot()[0]?.url).toBe(centreUrl('v1'))
    store.setView(null)
  })

  it('shares manifest reads between maps on the same host', async () => {
    let version = 'v1'
    const read = vi.fn(async () => Response.json({ sections: { '3,3': version } }))
    vi.stubGlobal('fetch', read)
    vi.stubGlobal('Image', class { async decode() {} })
    window.history.replaceState(null, '', '/?gateway=https://dcl.dev')
    vi.resetModules()
    const { satelliteDetailForHost } = await import('../features/map/satelliteTiles')
    const stores = [satelliteDetailForHost(), satelliteDetailForHost()]
    window.history.replaceState(null, '', '/')
    stores[0].setView(centre)
    await vi.advanceTimersByTimeAsync(10_000)
    stores[1].setView(centre)
    await settle()
    expect(read).toHaveBeenCalledTimes(1)
    version = 'v2'
    await vi.advanceTimersByTimeAsync(50_000)
    expect(read).toHaveBeenCalledTimes(2)
    for (const store of stores) expect(store.getSnapshot()[0]?.url).toContain('/v2/')
    for (const store of stores) store.setView(null)
  })

  it.each(['decentraland.org', 'decentraland.zone'])('loads classic %s tiles with the engine and releases their images', async (domain) => {
    window.history.replaceState(null, '', '/?baseDomain=' + domain)
    vi.resetModules()
    try {
      const { satelliteDetailForHost } = await import('../features/map/satelliteTiles')
      const fetchManifest = vi.fn(async () => Response.json({ sections: { '3,3': 'v2' } }))
      vi.stubGlobal('fetch', fetchManifest)
      const release = vi.fn()
      vi.stubGlobal('URL', class extends URL {
        static createObjectURL() { return 'blob:classic-jpeg' }
        static revokeObjectURL = release
      })
      const decoded: string[] = []
      vi.stubGlobal('Image', class {
        src = ''
        async decode() { decoded.push(this.src) }
      })
      const reader = vi.fn(async () => 'AAAA')
      const store = satelliteDetailForHost(reader)
      store.setView(centre)
      await settle()
      expect(fetchManifest).toHaveBeenCalledWith(`https://abgen-cdn.${domain}/SatelliteMaps/manifest.json`, expect.anything())
      expect(reader).toHaveBeenCalledWith('sections/3%2C3/v2/3/3%2C3.ktx2')
      expect(store.getSnapshot().map((t) => t.url)).toEqual(['blob:classic-jpeg'])
      expect(decoded).toEqual(['blob:classic-jpeg'])
      await vi.advanceTimersByTimeAsync(120_000)
      expect(fetchManifest).toHaveBeenCalledTimes(1)
      store.setView(null)
      expect(release).toHaveBeenCalledWith('blob:classic-jpeg')
    } finally { window.history.replaceState(null, '', '/') }
  })

  it.each([
    ['?gateway=https://dcl.dev', 'https://dcl.dev/satellite-maps'],
    ['?satelliteMaps=https://satellite-maps.decentraland.org', 'https://satellite-maps.decentraland.org']
  ])('keeps %s on its selected JPEG service even when imagery is missing', async (search, base) => {
    window.history.replaceState(null, '', '/' + search)
    vi.resetModules()
    try {
      const { satelliteDetailForHost } = await import('../features/map/satelliteTiles')
      const fetchManifest = vi.fn()
        .mockResolvedValueOnce(new Response(null, { status: 404 }))
        .mockResolvedValueOnce(Response.json({ sections: { '3,3': 'v2' } }))
      vi.stubGlobal('fetch', fetchManifest)
      const decoded: string[] = []
      vi.stubGlobal('Image', class {
        src = ''
        async decode() { decoded.push(this.src); throw new Error('tile missing') }
      })
      const reader = vi.fn(async () => 'AAAA')
      const store = satelliteDetailForHost(reader)
      store.setView(centre)
      await settle()
      expect(fetchManifest).toHaveBeenCalledWith(`${base}/manifest.json`, expect.anything())
      await vi.advanceTimersByTimeAsync(30_000)
      expect(decoded).toEqual([`${base}/sections/3%2C3/v2/3/3%2C3.jpg`])
      expect(store.getSnapshot()).toEqual([])
      expect(reader).not.toHaveBeenCalled()
      store.setView(null)
    } finally { window.history.replaceState(null, '', '/') }
  })

  it('uses the browser to read the manifest and decode the versioned JPEG', async () => {
    const fetchManifest = vi.fn(async () => Response.json({ sections: { '3,3': 'v2' } }))
    const decoded: string[] = []
    vi.stubGlobal('fetch', fetchManifest)
    vi.stubGlobal('Image', class {
      src = ''
      async decode() { decoded.push(this.src) }
    })
    const store = new SatelliteDetail({ base: BASE })
    store.setView(centre)
    await settle()
    expect(fetchManifest).toHaveBeenCalledWith(`${BASE}/manifest.json`, expect.anything())
    expect(decoded).toEqual([centreUrl('v2')])
    expect(store.getSnapshot().map((t) => t.url)).toEqual(decoded)
  })

  it.each([404, 500])('cancels the response body after a manifest error (%i)', async (status) => {
    const response = new Response('error', { status })
    const cancel = vi.spyOn(response.body!, 'cancel')
    vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce(Response.json({ sections: { '3,3': 'v1' } })).mockResolvedValueOnce(response))
    const store = new SatelliteDetail({ base: BASE, decodeTile: async () => {} })
    store.setView(centre)
    await settle()
    expect(store.getSnapshot()[0].url).toBe(centreUrl('v1'))
    await vi.advanceTimersByTimeAsync(60_000)
    expect(cancel).toHaveBeenCalledOnce()
    expect(store.getSnapshot()[0].url).toBe(centreUrl('v1'))
    store.setView(null)
  })

  it('backs off repeated manifest failures and resets the delay after recovery', async () => {
    let available = false
    const { store, loadManifest } = setup({ loadManifest: async () => available ? full('v1') : null })
    store.setView(centre)
    await vi.advanceTimersByTimeAsync(89_999)
    expect(loadManifest).toHaveBeenCalledTimes(2)
    available = true
    await vi.advanceTimersByTimeAsync(1)
    expect(loadManifest).toHaveBeenCalledTimes(3)
    available = false
    await vi.advanceTimersByTimeAsync(90_000)
    expect(loadManifest).toHaveBeenCalledTimes(5)
    store.setView(null)
  })

  it('backs off a failing tile and tries a new version immediately', async () => {
    let manifest = full('v1')
    const { store, requests } = setup({ loadManifest: async () => manifest })
    store.setView(centre)
    await settle()
    requests[0].reject()
    await vi.advanceTimersByTimeAsync(30_000)
    requests[1].reject()
    await vi.advanceTimersByTimeAsync(59_999)
    expect(requests).toHaveLength(2)
    await vi.advanceTimersByTimeAsync(1)
    requests[2].reject()
    manifest = full('v2')
    await vi.advanceTimersByTimeAsync(30_000)
    expect(requests[3].url).toBe(centreUrl('v2'))
    store.setView(null)
  })

  it('recovers when the manifest starts out missing, even with the view kept still', async () => {
    const fetchManifest = vi.fn().mockResolvedValueOnce(new Response(null, { status: 404 })).mockResolvedValueOnce(Response.json({ sections: { '3,3': 'v2' } }))
    vi.stubGlobal('fetch', fetchManifest)
    const decodeTile = vi.fn(async () => {})
    const store = new SatelliteDetail({ base: BASE, decodeTile })
    store.setView(centre)
    await settle()
    expect(decodeTile).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(30_000)
    expect(store.getSnapshot().map((t) => t.url)).toEqual([centreUrl('v2')])
  })

  it('keeps at most four requests in flight, loading central tiles first', async () => {
    const { store, requests } = setup()
    store.setView(view(around(0, 0, 2), 5))
    await settle()
    expect(requests).toHaveLength(4)
    expect(requests[0].url).toMatch(/\/8\/12[12]%2C12[12]\.jpg$/)
    requests[0].resolve()
    await settle()
    expect(requests).toHaveLength(5)
  })

  it('keeps the previous capture until the replacement JPEG is ready', async () => {
    let manifest = full('v1')
    const { store, requests } = setup({ loadManifest: async () => manifest })
    store.setView(centre)
    await settle()
    requests[0].resolve()
    await settle()
    manifest = full('v2')
    await vi.advanceTimersByTimeAsync(60_000)
    expect(requests.map((r) => r.url)).toEqual([centreUrl('v1'), centreUrl('v2')])
    expect(store.getSnapshot()[0].url).toBe(centreUrl('v1'))
    requests[1].resolve()
    await settle()
    expect(store.getSnapshot()[0].url).toBe(centreUrl('v2'))
    await vi.advanceTimersByTimeAsync(60_000)
    expect(requests).toHaveLength(2)
  })

  it('ignores a superseded capture that finishes after the new one', async () => {
    let manifest = full('v1')
    const { store, requests } = setup({ loadManifest: async () => manifest })
    store.setView(centre)
    await settle()
    manifest = full('v2')
    await vi.advanceTimersByTimeAsync(60_000)
    requests[1].resolve()
    await settle()
    requests[0].resolve()
    await settle()
    expect(store.getSnapshot()[0].url).toBe(centreUrl('v2'))
  })

  it('drops removed sections and draws one again when it returns', async () => {
    let manifest = full('v1')
    const { store, requests } = setup({ loadManifest: async () => manifest })
    store.setView(centre)
    await settle()
    requests[0].resolve()
    await settle()
    manifest = new Map()
    await vi.advanceTimersByTimeAsync(60_000)
    expect(store.getSnapshot()).toEqual([])
    manifest = full('v2')
    await vi.advanceTimersByTimeAsync(60_000)
    expect(requests.at(-1)?.url).toBe(centreUrl('v2'))
  })

  it('keeps coarser imagery until finer tiles have decoded, and retries a failed JPEG', async () => {
    const { store, requests } = setup()
    store.setView(centre)
    await settle()
    requests[0].resolve()
    await settle()
    store.setView(view(centre.rect, 5))
    await settle()
    const fine = requests.slice(1)
    expect(fine.length).toBeGreaterThan(0)
    for (const r of fine) r.reject()
    await settle()
    expect(store.getSnapshot().map((t) => t.level)).toEqual([3])
    await vi.advanceTimersByTimeAsync(30_000)
    for (const r of requests.slice(1 + fine.length)) r.resolve()
    await settle()
    expect(store.getSnapshot().every((t) => t.level === 8)).toBe(true)
  })

  it('stops polling and requesting tiles when closed and resumes on reopening', async () => {
    const { store, requests, loadManifest } = setup()
    store.setView(view(around(0, 0, 2), 5))
    await settle()
    store.setView(null)
    for (const r of requests) r.resolve()
    await vi.advanceTimersByTimeAsync(120_000)
    expect(requests).toHaveLength(4)
    expect(loadManifest).toHaveBeenCalledTimes(1)
    expect(store.getSnapshot()).toEqual([])
    store.setView(centre)
    await settle()
    expect(loadManifest).toHaveBeenCalledTimes(2)
  })

  it('releases the least recently drawn tile when the cache is full', async () => {
    const { store, requests } = setup({ capacity: 1 })
    store.setView(centre)
    await settle()
    requests[0].resolve()
    await settle()
    store.setView(view(around(100, -100, 0.5), 0))
    await settle()
    requests[1].resolve()
    await settle()
    store.setView(centre)
    await settle()
    expect(requests.map((r) => r.url).filter((url) => url === centreUrl('v1'))).toHaveLength(2)
  })
})
