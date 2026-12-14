import { afterEach, beforeEach, describe, it, expect, vi, type MockInstance } from 'vitest'

// The world domain's scene report (bridge-scene/src/domains/world): what its poll reads from the
// scene API while the player stands still, and what it sends when the realm changes under them.
vi.mock('../../bridge-scene/node_modules/@dcl/sdk/ecs.js', () => ({ engine: {}, Transform: { getOrNull: () => null } }))
const getPlayer = vi.hoisted(() => vi.fn())
vi.mock('../../bridge-scene/node_modules/@dcl/sdk/players/index.js', () => ({ getPlayer }))
vi.mock('~system/RestrictedActions', () => ({ teleportTo: vi.fn() }))
const getRealm = vi.hoisted(() => vi.fn())
vi.mock('~system/Runtime', () => ({ getRealm }))
const BevyApi = vi.hoisted(() => ({
  liveSceneInfo: vi.fn(),
  getSatelliteView: vi.fn(),
  getMicState: vi.fn()
}))
vi.mock('../../bridge-scene/src/bevy-api', () => ({ BevyApi }))

const { registerWorld } = await import('../../bridge-scene/src/domains/world')

type Sent = { kind: string; realm?: string; title?: string }

const GENESIS = { realmInfo: { baseUrl: 'https://realm.example', realmName: 'main', isPreview: false } }
const WORLD = { realmInfo: { baseUrl: 'https://worlds.example/world', realmName: 'boedo.dcl.eth', isPreview: false } }

/** The domain on a fake bridge: what it sent to the page, and one frame of its systems. */
function bridge(): { sent: Sent[]; tick: (dt: number) => Promise<void> } {
  const sent: Sent[] = []
  const systems: Array<(dt: number) => void> = []
  registerWorld({
    send: (msg) => sent.push(msg as never),
    on: () => undefined,
    push: (system) => systems.push(system)
  })
  return {
    sent,
    tick: async (dt) => {
      for (const system of systems) system(dt)
      await new Promise((resolve) => setTimeout(resolve))
    }
  }
}

const sceneReports = (sent: Sent[]): Sent[] => sent.filter((m) => m.kind === 'sceneInfo')
/** The line the domain logs for each realm it reports. */
const realmLine = (realm: typeof GENESIS): string =>
  `[world] realm baseUrl=${realm.realmInfo.baseUrl} name=${realm.realmInfo.realmName} preview=false satelliteView=null`

describe("the bridge's scene report", () => {
  let logged: MockInstance<typeof console.log>
  afterEach(() => logged.mockRestore())
  beforeEach(() => {
    logged = vi.spyOn(console, 'log').mockImplementation(() => undefined)
    getPlayer.mockReset()
    getPlayer.mockReturnValue({ position: { x: 8, y: 0, z: 8 } })
    getRealm.mockReset()
    getRealm.mockResolvedValue(GENESIS)
    BevyApi.liveSceneInfo.mockReset()
    BevyApi.liveSceneInfo.mockResolvedValue([{ hash: 'scene', title: 'Plaza', isSuper: false, isPortable: false, parcels: [{ x: 0, y: 0 }] }])
    BevyApi.getSatelliteView.mockReset()
    BevyApi.getSatelliteView.mockResolvedValue(null)
    BevyApi.getMicState.mockReset()
    BevyApi.getMicState.mockResolvedValue({ enabled: false, available: true, scene_blocked: false, refusals: 0 })
  })

  it('reads no realm while the player stands on a reported parcel', async () => {
    const b = bridge()
    await b.tick(0.3)
    await b.tick(0.3)
    expect(sceneReports(b.sent).at(-1)).toMatchObject({ realm: 'main', title: 'Plaza' })
    const reports = sceneReports(b.sent).length
    getRealm.mockClear()
    BevyApi.liveSceneInfo.mockClear()
    // three polls of the scene report, short of the realm poll's 2 s
    for (let i = 0; i < 3; i++) await b.tick(0.3)
    expect(getRealm).not.toHaveBeenCalled()
    expect(BevyApi.liveSceneInfo).not.toHaveBeenCalled()
    expect(sceneReports(b.sent)).toHaveLength(reports)
    expect(logged.mock.calls).toEqual([[realmLine(GENESIS)]])
  })

  it('reports the scene again, with the new realm, when the realm changes on the same parcel', async () => {
    const b = bridge()
    await b.tick(0.3)
    await b.tick(0.3)
    const reports = sceneReports(b.sent).length
    getRealm.mockResolvedValue(WORLD)
    await b.tick(2)
    await b.tick(0.3)
    expect(b.sent.filter((m) => m.kind === 'realmInfo').at(-1)).toMatchObject({ realm: 'boedo.dcl.eth' })
    expect(sceneReports(b.sent).length).toBeGreaterThan(reports)
    expect(sceneReports(b.sent).at(-1)).toMatchObject({ realm: 'boedo.dcl.eth', title: 'Plaza' })
    expect(logged.mock.calls).toEqual([[realmLine(GENESIS)], [realmLine(WORLD)]])
  })

  it('reports nothing when the realm read fails, and asks again on the next poll', async () => {
    getRealm.mockRejectedValue(new Error('no realm info'))
    const b = bridge()
    await b.tick(0.3)
    await b.tick(0.3)
    expect(sceneReports(b.sent)).toEqual([])
    getRealm.mockResolvedValue(GENESIS)
    await b.tick(0.3)
    expect(sceneReports(b.sent).at(-1)).toMatchObject({ realm: 'main', title: 'Plaza' })
    expect(logged.mock.calls).toEqual([])
  })
})
