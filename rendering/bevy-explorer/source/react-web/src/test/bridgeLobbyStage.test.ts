// The lobby stage in the bridge (bridge-scene/src/domains/avatarPreview): no stage is drawn until the engine has
// said which looks the session offers, the page's stored choice shows only while it is offered, and the page is
// told the offer. The engine's ECS is a fake that keeps components as plain records.
import { describe, expect, it, vi } from 'vitest'
import type { Ctx } from '../../bridge-scene/src/bridge'
import type { PageToScene, SceneToPage } from '@explorer-core/engine/protocol'

const ecs = vi.hoisted(() => {
  type Record_ = Record<string, unknown>
  const stores = new Map<string, Map<number, Record_>>()
  const component = (name: string) => {
    const store = new Map<number, Record_>()
    stores.set(name, store)
    const put = (e: number, value: Record_ = {}): Record_ => {
      store.set(e, { ...value })
      return store.get(e)!
    }
    return {
      create: put,
      createOrReplace: put,
      get: (e: number) => store.get(e),
      getOrNull: (e: number) => store.get(e) ?? null,
      getMutable: (e: number) => {
        if (!store.has(e)) store.set(e, {})
        return store.get(e)!
      },
      getMutableOrNull: (e: number) => store.get(e) ?? null,
      has: (e: number) => store.has(e),
      deleteFrom: (e: number) => store.delete(e)
    }
  }
  let next = 512
  const module = {
    engine: { RootEntity: 0, addEntity: () => next++, removeEntity: () => undefined },
    AssetLoadLoadingState: component('AssetLoadLoadingState'),
    AvatarShape: component('AvatarShape'),
    CameraLayer: component('CameraLayer'),
    CameraLayers: component('CameraLayers'),
    Material: { setPbrMaterial: () => undefined },
    MeshRenderer: { setCylinder: () => undefined },
    PrimaryPointerInfo: component('PrimaryPointerInfo'),
    TextureCamera: component('TextureCamera'),
    Transform: component('Transform')
  }
  const reset = (): void => stores.forEach((s) => s.clear())
  return { stores, module, reset }
})

vi.mock('../../bridge-scene/node_modules/@dcl/sdk/ecs.js', () => ecs.module)
vi.mock('../../bridge-scene/node_modules/@dcl/sdk/math.js', () => {
  const v = (x: number, y: number, z: number) => ({ x, y, z })
  return {
    Vector3: { create: v, Zero: () => v(0, 0, 0), One: () => v(1, 1, 1), rotate: (a: unknown) => a },
    Color4: { create: (r: number, g: number, b: number, a: number) => ({ r, g, b, a }), lerp: (a: unknown) => a },
    Quaternion: {
      create: (x = 0, y = 0, z = 0, w = 1) => ({ x, y, z, w }),
      fromEulerDegrees: () => ({ x: 0, y: 0, z: 0, w: 1 }),
      fromAngleAxis: () => ({ x: 0, y: 0, z: 0, w: 1 }),
      multiply: (a: unknown) => a
    }
  }
})
vi.mock('../../bridge-scene/node_modules/@dcl/sdk/players/index.js', () => ({ getPlayer: () => null }))
vi.mock('../../bridge-scene/node_modules/@dcl/react-ecs/dist/index.js', () => ({ default: { createElement: () => null }, UiEntity: () => null }))
const draft = vi.hoisted(() => ({ look: null as Record<string, unknown> | null }))
vi.mock('../../bridge-scene/src/domains/avatarDraft', () => ({ currentLook: () => draft.look }))
const { api } = vi.hoisted(() => ({ api: {} as Record<string, unknown> }))
vi.mock('../../bridge-scene/src/bevy-api', () => ({ BevyApi: api }))


const LOBBY = { x: 0, y: 0, width: 1920, height: 1080 }

/** A fresh bridge whose engine answers the looks on offer with `offer` (undefined: an engine without the call). */
async function openLobby(offer: (() => Promise<string[]>) | undefined) {
  vi.resetModules()
  ecs.reset()
  draft.look = null
  for (const key of Object.keys(api)) delete api[key]
  const setLobbyStage = vi.fn(async (_stage: unknown) => undefined)
  api.setLobbyStage = setLobbyStage
  if (offer != null) api.getLobbyStagePresets = offer
  const { registerAvatarPreview } = await import('../../bridge-scene/src/domains/avatarPreview')
  const handlers = new Map<string, (msg: PageToScene) => void>()
  const sent: SceneToPage[] = []
  const ctx = {
    send: (msg: SceneToPage) => sent.push(msg),
    on: (kind: string, handler: (msg: PageToScene) => void) => handlers.set(kind, handler),
    push: () => undefined
  } as unknown as Ctx
  registerAvatarPreview(ctx)
  const report = (stagePreset?: string): void => handlers.get('engineViewport')!({ kind: 'engineViewport', region: 'lobby', rect: LOBBY, dpr: 1, stagePreset } as PageToScene)
  const reportRect = (rect: { x: number; y: number; width: number; height: number }): void => handlers.get('engineViewport')!({ kind: 'engineViewport', region: 'lobby', rect, dpr: 1 } as PageToScene)
  const shown = (): unknown[] => setLobbyStage.mock.calls.map(([stage]) => (stage as { preset: string } | null)?.preset ?? null)
  const told = (): string[][] => sent.filter((m) => m.kind === 'lobbyStagePresets').map((m) => (m as { ids: string[] }).ids)
  return { report, reportRect, shown, told }
}

const settled = async (): Promise<void> => {
  await Promise.resolve()
  await Promise.resolve()
}

describe('the lobby stage and the looks on offer', () => {
  it('draws no stage until the engine has said what it offers, then the default look for a choice not offered', async () => {
    let answer: (ids: string[]) => void = () => undefined
    const h = await openLobby(() => new Promise<string[]>((resolve) => (answer = resolve)))
    h.report('halloween-2026')
    expect(h.shown()).toEqual([])
    expect(h.told()).toEqual([])

    answer(['holidays-2026', 'game-world'])
    await settled()
    expect(h.shown()).toEqual(['holidays-2026'])
    expect(h.told()).toEqual([['holidays-2026', 'game-world']])

    // a choice on offer shows; one that is not leaves the default up
    h.report('game-world')
    expect(h.shown()).toEqual(['holidays-2026', 'game-world'])
    h.report('halloween-2026')
    expect(h.shown()).toEqual(['holidays-2026', 'game-world', 'holidays-2026'])
    // the page is told again with every report
    expect(h.told()).toHaveLength(3)
  })

  it('shows the stored choice at once when it is on offer, and the default one with no choice', async () => {
    const h = await openLobby(async () => ['game-world', 'halloween-2026', 'holidays-2026'])
    await settled()
    h.report('halloween-2026')
    expect(h.shown()).toEqual(['halloween-2026'])

    const fresh = await openLobby(async () => ['holidays-2026', 'game-world'])
    await settled()
    fresh.report()
    expect(fresh.shown()).toEqual(['holidays-2026'])
  })

  it('offers every look with an engine that predates the call, fails it or names none', async () => {
    const all = ['game-world', 'halloween-2026', 'holidays-2026']
    const old = await openLobby(undefined)
    old.report('halloween-2026')
    expect(old.shown()).toEqual(['halloween-2026'])
    // told when the offer settles and again with the report
    expect(old.told()).toEqual([all, all])

    const failing = await openLobby(async () => Promise.reject(new Error('no')))
    const logged = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    await settled()
    logged.mockRestore()
    failing.report()
    expect(failing.shown()).toEqual(['game-world'])
    expect(failing.told()).toEqual([all, all])

    const unknown = await openLobby(async () => ['not-a-look'])
    await settled()
    unknown.report('holidays-2026')
    expect(unknown.shown()).toEqual(['holidays-2026'])
  })
})

describe("the lobby camera's field of view", () => {
  const camera = (): { mode: { perspective: { fieldOfView: number } } } => [...ecs.stores.get('TextureCamera')!.values()][0] as never
  const report = async () => {
    const h = await openLobby(async () => ['game-world'])
    await settled()
    const { lobbyFov, lobbyPitch } = await import('../../bridge-scene/src/domains/avatarPreview')
    return { h, lobbyFov, lobbyPitch }
  }

  it('is the same up to the widest frame shown whole, and keeps the width of view past it', async () => {
    const { lobbyFov, lobbyPitch } = await report()
    const full = (26.2 * Math.PI) / 180
    expect(lobbyFov(1)).toBe(full)
    expect(lobbyFov(1.89)).toBe(full)
    // twice as wide a frame: half the height of view, the same width
    const wide = lobbyFov(3.78)
    expect(Math.tan(wide / 2) * 3.78).toBeCloseTo(Math.tan(full / 2) * 1.89, 10)
    expect(wide).toBeLessThan(full)
    expect(lobbyFov(NaN)).toBe(full)
    // the target stays 55% down the frame: the pitch eases as the view narrows
    const below = (fov: number): number => Math.tan(Math.atan2(1, 6) - lobbyPitch(fov)) / Math.tan(fov / 2)
    expect(below(full)).toBeCloseTo(0.1, 10)
    expect(below(wide)).toBeCloseTo(0.1, 10)
  })

  it('follows the region as it is reported and resized', async () => {
    const { h, lobbyFov } = await report()
    h.reportRect({ x: 0, y: 0, width: 2200, height: 1000 })
    expect(camera().mode.perspective.fieldOfView).toBeCloseTo(lobbyFov(2.2), 10)
    h.reportRect({ x: 0, y: 0, width: 1600, height: 1000 })
    expect(camera().mode.perspective.fieldOfView).toBeCloseTo(lobbyFov(1.6), 10)
    h.reportRect({ x: 0, y: 0, width: 2500, height: 1000 })
    expect(camera().mode.perspective.fieldOfView).toBeCloseTo(lobbyFov(2.5), 10)
  })
})

