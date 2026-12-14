import { afterEach, beforeEach, describe, it, expect, vi } from 'vitest'

// The world domain's travel handlers (bridge-scene/src/domains/world): what the page's teleport and
// changeRealm ask of the scene API's teleportTo, and the travelResult each is answered with; and
// what a reload asks of the engine's console and of teleportTo.
vi.mock('../../bridge-scene/node_modules/@dcl/sdk/ecs.js', () => ({ engine: {}, Transform: { getOrNull: () => null } }))
const getPlayer = vi.hoisted(() => vi.fn())
vi.mock('../../bridge-scene/node_modules/@dcl/sdk/players/index.js', () => ({ getPlayer }))
const teleportTo = vi.hoisted(() => vi.fn())
vi.mock('~system/RestrictedActions', () => ({ teleportTo }))
const getRealm = vi.hoisted(() => vi.fn())
vi.mock('~system/Runtime', () => ({ getRealm }))
const BevyApi = vi.hoisted(() => ({}) as { consoleCommand?: (command: string, args: string[]) => Promise<string>; liveSceneInfo?: () => Promise<unknown[]> })
vi.mock('../../bridge-scene/src/bevy-api', () => ({ BevyApi }))

const { registerWorld } = await import('../../bridge-scene/src/domains/world')

type Sent = { kind: string; travelId?: number; realm?: string; ok?: boolean; message?: string; chat?: { message: string } }

/** The domain on a fake bridge: what it sent to the page, and its handlers. */
function bridge(): { sent: Sent[]; on: Map<string, (msg?: unknown) => void> } {
  const sent: Sent[] = []
  const on = new Map<string, (msg?: unknown) => void>()
  registerWorld({
    send: (msg) => sent.push(msg as never),
    on: (kind, handler) => on.set(kind, handler as (msg?: unknown) => void),
    push: () => undefined
  })
  return { sent, on }
}

const settled = (): Promise<void> => new Promise((resolve) => setTimeout(resolve))

// each test's console output and engine API are its own
afterEach(() => {
  vi.restoreAllMocks()
  delete BevyApi.consoleCommand
  delete BevyApi.liveSceneInfo
})

describe("the bridge's travel handlers", () => {
  beforeEach(() => {
    teleportTo.mockReset()
    teleportTo.mockResolvedValue({})
    getPlayer.mockReset()
    getPlayer.mockReturnValue(null)
    getRealm.mockReset()
    getRealm.mockResolvedValue({})
  })

  it('a teleport inside the realm answers too, with no realm', async () => {
    const b = bridge()
    b.on.get('teleport')?.({ kind: 'teleport', x: 1, y: 2, spawnPoint: 'roof', travelId: -1 })
    expect(teleportTo).toHaveBeenCalledWith({ worldCoordinates: { x: 1, y: 2 }, realm: undefined, spawnPoint: 'roof' })
    await settled()
    expect(b.sent).toEqual([{ kind: 'travelResult', travelId: -1, realm: '', ok: true }])
  })

  it('a teleport to a realm carries its parcel and spawn point, and answers with the realm', async () => {
    const b = bridge()
    b.on.get('teleport')?.({ kind: 'teleport', realm: 'mana.dcl.eth', x: 3, y: 4, spawnPoint: 'door', travelId: 2 })
    expect(teleportTo).toHaveBeenCalledWith({ worldCoordinates: { x: 3, y: 4 }, realm: 'mana.dcl.eth', spawnPoint: 'door' })
    await settled()
    expect(b.sent).toEqual([{ kind: 'travelResult', travelId: 2, realm: 'mana.dcl.eth', ok: true }])
  })

  it('a realm change forwards the spawn point, with no parcel', async () => {
    const b = bridge()
    b.on.get('changeRealm')?.({ kind: 'changeRealm', realm: 'mana.dcl.eth', spawnPoint: 'door', travelId: 3 })
    expect(teleportTo).toHaveBeenCalledWith({ realm: 'mana.dcl.eth', spawnPoint: 'door' })
    await settled()
    expect(b.sent).toEqual([{ kind: 'travelResult', travelId: 3, realm: 'mana.dcl.eth', ok: true }])
  })

  it("a refusal is answered in the engine's words", async () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined)
    teleportTo.mockRejectedValue(new Error('status: 404 Not Found'))
    const b = bridge()
    b.on.get('changeRealm')?.({ kind: 'changeRealm', realm: 'nowhere.dcl.eth', travelId: 4 })
    b.on.get('teleport')?.({ kind: 'teleport', x: 1, y: 2, travelId: -2 })
    await settled()
    expect(b.sent).toEqual([
      { kind: 'travelResult', travelId: 4, realm: 'nowhere.dcl.eth', ok: false, message: 'status: 404 Not Found' },
      { kind: 'travelResult', travelId: -2, realm: '', ok: false, message: 'status: 404 Not Found' }
    ])
  })

  it('a request without an id is not answered', async () => {
    const b = bridge()
    b.on.get('teleport')?.({ kind: 'teleport', x: 1, y: 2 })
    await settled()
    expect(teleportTo).toHaveBeenCalledWith({ worldCoordinates: { x: 1, y: 2 }, realm: undefined, spawnPoint: undefined })
    expect(b.sent).toEqual([])
  })
})

describe("the bridge's reload handler", () => {
  // the player stands on parcel 7,11, inside the scene `bafy-here`
  const scenes = [
    { hash: 'bafy-hud', title: 'hud', isSuper: true, isPortable: false, parcels: [{ x: 7, y: 11 }] },
    { hash: 'bafy-wearable', title: 'wearable', isSuper: false, isPortable: true, parcels: [{ x: 7, y: 11 }] },
    { hash: 'bafy-here', title: 'Here', isSuper: false, isPortable: false, parcels: [{ x: 6, y: 11 }, { x: 7, y: 11 }] },
    { hash: 'bafy-there', title: 'There', isSuper: false, isPortable: false, parcels: [{ x: 0, y: 0 }] }
  ]
  const consoleCommand = vi.fn()
  // the engine calls of a reload, in the order they were made
  const calls: string[] = []

  beforeEach(() => {
    calls.length = 0
    teleportTo.mockReset()
    teleportTo.mockImplementation(async (request: { worldCoordinates?: { x: number; y: number }; realm?: string }) => {
      calls.push(`teleport ${request.worldCoordinates?.x},${request.worldCoordinates?.y} ${request.realm ?? 'same realm'}`)
      return {}
    })
    getPlayer.mockReset()
    getPlayer.mockReturnValue({ position: { x: 7 * 16 + 3, y: 20, z: 11 * 16 + 9 } })
    getRealm.mockReset()
    getRealm.mockResolvedValue({ realmInfo: { isPreview: false } })
    consoleCommand.mockReset()
    consoleCommand.mockImplementation(async (command: string, args: string[]) => {
      calls.push([command, ...args].join(' '))
      return ''
    })
    BevyApi.consoleCommand = consoleCommand
    BevyApi.liveSceneInfo = async () => scenes
  })

  const chatLines = (sent: Sent[]): string[] => sent.filter((m) => m.kind === 'chat').map((m) => m.chat?.message ?? '')

  it("reloads the scene under the player, then sends the player to that scene's spawn point", async () => {
    const b = bridge()
    b.on.get('reloadScene')?.({ kind: 'reloadScene' })
    await settled()
    expect(calls).toEqual(['reload bafy-here', 'teleport 7,11 same realm'])
    expect(teleportTo).toHaveBeenCalledWith({ worldCoordinates: { x: 7, y: 11 } })
    expect(chatLines(b.sent)).toEqual(['Reloading Here…'])
  })

  it('keeps the player in place in a preview', async () => {
    getRealm.mockResolvedValue({ realmInfo: { isPreview: true } })
    const b = bridge()
    b.on.get('reloadScene')?.({ kind: 'reloadScene' })
    await settled()
    expect(calls).toEqual(['reload bafy-here'])
    expect(chatLines(b.sent)).toEqual(['Reloading Here…'])
  })

  it('reloads a scene asked for by its hash without moving the player', async () => {
    const b = bridge()
    b.on.get('reloadScene')?.({ kind: 'reloadScene', scene: 'bafy-there' })
    await settled()
    expect(calls).toEqual(['reload bafy-there'])
    expect(chatLines(b.sent)).toEqual(['Reloading There…'])
  })

  it('moves nobody when no parcel scene is under the player', async () => {
    getPlayer.mockReturnValue({ position: { x: 40 * 16 + 1, y: 0, z: 40 * 16 + 1 } })
    const b = bridge()
    b.on.get('reloadScene')?.({ kind: 'reloadScene' })
    await settled()
    expect(calls).toEqual([])
    expect(chatLines(b.sent)).toEqual(['Could not find the current scene to reload.'])
  })

  it('moves nobody when the engine refuses the reload', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined)
    consoleCommand.mockRejectedValue(new Error('bafy-here not found'))
    const b = bridge()
    b.on.get('reloadScene')?.({ kind: 'reloadScene' })
    await settled()
    expect(teleportTo).not.toHaveBeenCalled()
    expect(chatLines(b.sent)).toEqual(['Reload failed.'])
  })

  it('a refused teleport leaves the reload answered as done', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined)
    teleportTo.mockRejectedValue(new Error('User declined'))
    const b = bridge()
    b.on.get('reloadScene')?.({ kind: 'reloadScene' })
    await settled()
    expect(chatLines(b.sent)).toEqual(['Reloading Here…'])
    // the reload ran and the teleport was asked for; its refusal is not a failed reload
    expect(calls).toEqual(['reload bafy-here'])
    expect(teleportTo).toHaveBeenCalledWith({ worldCoordinates: { x: 7, y: 11 } })
  })
})
