// The Shop's avatar preview in the bridge (bridge-scene/src/domains/avatarPreview): the camera framed as the Shop's
// page draws the avatar, eased from one page's framing to another's while the stage stays up, the engine's own
// nametag put on the avatar as the page asks, and the emote the Shop or the Backpack plays on it. And the Backpack's
// own camera beside it: the wheel and the drag the Shop's stage leaves alone. Also the outfit pictures' queues: the
// Backpack's and the off-screen ones. The engine's ECS is a fake that keeps components as plain records.
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import type { Ctx } from '../../bridge-scene/src/bridge'
import { PREVIEW_MIN_ZOOM, type PageToScene } from '@explorer-core/engine/protocol'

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
    PostProcessing: component('PostProcessing'),
    PrimaryPointerInfo: component('PrimaryPointerInfo'),
    TextureCamera: component('TextureCamera'),
    Tonemapping: { TONEMAP_DEFAULT: 0, TONEMAP_NONE: 1, TONEMAP_ACES: 2 },
    Transform: component('Transform')
  }
  // what each camera carried as PostProcessing when its TextureCamera was created
  const effectsAtCamera: unknown[] = []
  const camera = module.TextureCamera
  module.TextureCamera = {
    ...camera,
    create: (e: number, value?: Record_) => {
      effectsAtCamera.push(stores.get('PostProcessing')!.get(e))
      return camera.create(e, value)
    }
  }
  const reset = (): void => {
    stores.forEach((s) => s.clear())
    effectsAtCamera.length = 0
  }
  return { stores, module, reset, effectsAtCamera }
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

const { BACKPACK_FOV, SHOP_FRAMING, SHOP_NAMES_FRAMING, SHOP_NAMETAG_SCALE, fovForRange, rangeForFov } = await import('../../bridge-scene/src/domains/previewView')

const WINDOW = { x: 0, y: 138, width: 573, height: 942 }
const STAGE = { x: 0, y: 68, width: 1920, height: 1080 }

/** A fresh preview: the Backpack's own, or with the Shop's stage up on a page of `framing`. */
async function openShop(framing: 'names' | 'catalog' | null, overLobby = false) {
  vi.resetModules()
  ecs.reset()
  draft.look = null
  const { registerAvatarPreview } = await import('../../bridge-scene/src/domains/avatarPreview')
  const handlers = new Map<string, (msg: PageToScene) => void>()
  const systems: ((dt: number) => void)[] = []
  const ctx = {
    send: () => undefined,
    on: (kind: string, handler: (msg: PageToScene) => void) => handlers.set(kind, handler),
    push: (s: (dt: number) => void) => systems.push(s)
  } as unknown as Ctx
  registerAvatarPreview(ctx)
  const emit = (msg: PageToScene): void => handlers.get(msg.kind)!(msg)
  const frame = (dt = 0): void => systems.forEach((s) => s(dt))
  /** The vertical range of the preview's orthographic camera: the framing's, zoomed. The newest camera: the fake
   *  engine keeps the ones of the previews that went. */
  const camera = (): number => {
    const cam = [...ecs.stores.get('TextureCamera')!.values()].at(-1) as { mode: { orthographic: { verticalRange: number } } }
    return cam.mode.orthographic.verticalRange
  }
  /** The height at the avatar the camera's view is centred on, less the camera's own (fixed) rise over it. */
  const height = (): number => {
    const entity = [...ecs.stores.get('TextureCamera')!.keys()].at(-1)!
    return (ecs.stores.get('Transform')!.get(entity) as { position: { y: number } }).position.y
  }
  if (overLobby) emit({ kind: 'engineViewport', region: 'lobby', rect: STAGE, dpr: 1 } as PageToScene)
  emit({ kind: 'engineViewport', region: 'avatarPreview', rect: WINDOW, dpr: 1 } as PageToScene)
  if (framing != null) emit({ kind: 'previewStage', rect: STAGE, framing } as PageToScene)
  frame()
  frame()
  return { emit, frame, camera, height }
}

// The Backpack's framings (avatarPreview's FRAMING): the whole body, the upper body and the head.
const BODY = 5.6
const TOP = 3.96
const HEAD = 2.5
const STEP = Math.pow(6, 0.7)
const WIDEST = rangeForFov(BACKPACK_FOV.widest, BODY)
const TIGHTEST = rangeForFov(BACKPACK_FOV.tightest, BODY)
/** Long enough for the view to reach what the wheel asked for. */
const settle = (preview: { frame: (dt?: number) => void }): void => {
  for (let i = 0; i < 400; i++) preview.frame(1 / 60)
}

describe("the Backpack's camera", () => {
  it('zooms in with the wheel, following it over the next frames, and stops at the tightest view', async () => {
    const backpack = await openShop(null)
    expect(backpack.camera()).toBeCloseTo(BODY, 9)
    backpack.emit({ kind: 'previewScroll', delta: 6 } as PageToScene)
    expect(backpack.camera()).toBeCloseTo(BODY, 9)
    backpack.frame(1 / 60)
    const first = backpack.camera()
    expect(first).toBeLessThan(BODY)
    backpack.frame(1 / 60)
    expect(backpack.camera()).toBeLessThan(first)
    settle(backpack)
    expect(backpack.camera()).toBeCloseTo(rangeForFov(BACKPACK_FOV.body - Math.pow(6, 0.7), BODY), 6)

    for (let i = 0; i < 12; i++) {
      backpack.emit({ kind: 'previewScroll', delta: 6 } as PageToScene)
      settle(backpack)
    }
    expect(backpack.camera()).toBeCloseTo(TIGHTEST, 6)
  })

  it("zooms out of a category's framing to the whole body, back at the whole body's height", async () => {
    const backpack = await openShop(null)
    const whole = backpack.height()
    backpack.emit({ kind: 'previewFocus', focus: 'top' } as PageToScene)
    backpack.frame(0.6)
    expect(backpack.camera()).toBeCloseTo(TOP, 9)
    expect(backpack.height()).toBeGreaterThan(whole)

    const top = backpack.height()
    backpack.emit({ kind: 'previewScroll', delta: -6 } as PageToScene)
    expect(backpack.height()).toBe(top)
    backpack.frame(1 / 60)
    expect(top - backpack.height()).toBeGreaterThan(0)
    expect(top - backpack.height()).toBeLessThan(0.05)

    for (let i = 0; i < 12; i++) {
      backpack.emit({ kind: 'previewScroll', delta: -6 } as PageToScene)
      settle(backpack)
    }
    expect(backpack.camera()).toBeCloseTo(WIDEST, 6)
    expect(backpack.camera()).toBeGreaterThan(BODY)
    expect(backpack.height()).toBeCloseTo(whole, 6)
  })

  it("gives a category its own framing whatever the wheel had left, and the same category's again when asked", async () => {
    const backpack = await openShop(null)
    for (let i = 0; i < 3; i++) backpack.emit({ kind: 'previewScroll', delta: 6 } as PageToScene)
    settle(backpack)
    expect(backpack.camera()).toBeCloseTo(rangeForFov(BACKPACK_FOV.body - 3 * STEP, BODY), 6)

    backpack.emit({ kind: 'previewFocus', focus: 'top' } as PageToScene)
    backpack.frame(0.6)
    expect(backpack.camera()).toBeCloseTo(TOP, 9)

    backpack.emit({ kind: 'previewScroll', delta: 6 } as PageToScene)
    settle(backpack)
    expect(backpack.camera()).toBeLessThan(TOP)
    backpack.emit({ kind: 'previewFocus', focus: 'top' } as PageToScene)
    backpack.frame(0.6)
    expect(backpack.camera()).toBeCloseTo(TOP, 9)
    // and a wheel turned before the pick no longer pulls the view
    settle(backpack)
    expect(backpack.camera()).toBeCloseTo(TOP, 9)
  })

  it('counts every notch of a wheel turned faster than the view follows', async () => {
    const together = await openShop(null)
    for (let i = 0; i < 5; i++) together.emit({ kind: 'previewScroll', delta: 6 } as PageToScene)
    settle(together)
    expect(together.camera()).toBeCloseTo(rangeForFov(BACKPACK_FOV.body - 5 * STEP, BODY), 6)

    const apart = await openShop(null)
    for (let i = 0; i < 5; i++) {
      apart.emit({ kind: 'previewScroll', delta: 6 } as PageToScene)
      apart.frame(1 / 60)
    }
    settle(apart)
    expect(apart.camera()).toBeCloseTo(rangeForFov(BACKPACK_FOV.body - 5 * STEP, BODY), 6)

    const batched = await openShop(null)
    batched.emit({ kind: 'previewScroll', delta: 30 } as PageToScene)
    settle(batched)
    expect(batched.camera()).toBeCloseTo(rangeForFov(BACKPACK_FOV.body - 5 * STEP, BODY), 6)

    const fine = await openShop(null)
    for (let i = 0; i < 25; i++) {
      fine.emit({ kind: 'previewScroll', delta: 0.24 } as PageToScene)
      fine.frame(1 / 60)
    }
    settle(fine)
    expect(fine.camera()).toBeCloseTo(rangeForFov(BACKPACK_FOV.body - STEP, BODY), 6)

    const past = await openShop(null)
    for (let i = 0; i < 12; i++) past.emit({ kind: 'previewScroll', delta: 6 } as PageToScene)
    settle(past)
    expect(past.camera()).toBeCloseTo(TIGHTEST, 6)

    const whole = past.height()
    past.emit({ kind: 'previewFocus', focus: 'shoes' } as PageToScene)
    past.frame(0.6)
    for (let i = 0; i < 12; i++) {
      past.emit({ kind: 'previewScroll', delta: -6 } as PageToScene)
      past.frame(1 / 60)
    }
    settle(past)
    expect(past.camera()).toBeCloseTo(WIDEST, 6)
    expect(past.height()).toBeCloseTo(whole, 6)
  })

  it("steps from a category's framing when the wheel turns while the view is still easing to it", async () => {
    const framed = await openShop(null)
    framed.emit({ kind: 'previewFocus', focus: 'head' } as PageToScene)
    framed.frame(0.6)
    expect(framed.camera()).toBeCloseTo(HEAD, 9)
    const head = framed.height()

    const halfway = async () => {
      const backpack = await openShop(null)
      backpack.emit({ kind: 'previewFocus', focus: 'head' } as PageToScene)
      for (let i = 0; i < 17; i++) backpack.frame(1 / 60)
      const before = backpack.camera()
      backpack.frame(1 / 60)
      return { backpack, eased: Math.abs(backpack.camera() - before) }
    }

    const zoomIn = await halfway()
    const mid = zoomIn.backpack.camera()
    zoomIn.backpack.emit({ kind: 'previewScroll', delta: 6 } as PageToScene)
    expect(zoomIn.backpack.camera()).toBe(mid)
    zoomIn.backpack.frame(1 / 60)
    expect(Math.abs(zoomIn.backpack.camera() - mid)).toBeLessThan(zoomIn.eased * 1.5)
    settle(zoomIn.backpack)
    expect(zoomIn.backpack.camera()).toBeCloseTo(rangeForFov(Math.max(BACKPACK_FOV.tightest, fovForRange(HEAD, BODY) - STEP), BODY), 6)
    expect(zoomIn.backpack.height()).toBeCloseTo(head, 6)
    zoomIn.backpack.emit({ kind: 'previewFocus', focus: 'head' } as PageToScene)
    zoomIn.backpack.frame(0.6)
    expect(zoomIn.backpack.camera()).toBeCloseTo(HEAD, 9)
    expect(zoomIn.backpack.height()).toBeCloseTo(head, 9)

    const zoomOut = await halfway()
    zoomOut.backpack.emit({ kind: 'previewScroll', delta: -6 } as PageToScene)
    zoomOut.backpack.frame(1 / 60)
    zoomOut.backpack.emit({ kind: 'previewScroll', delta: -6 } as PageToScene)
    settle(zoomOut.backpack)
    expect(zoomOut.backpack.camera()).toBeCloseTo(rangeForFov(fovForRange(HEAD, BODY) + 2 * STEP, BODY), 6)
  })

  it('moves the view the wheel is still bringing in by as much as a drag asks', async () => {
    const backpack = await openShop(null)
    backpack.emit({ kind: 'previewFocus', focus: 'top' } as PageToScene)
    backpack.frame(0.6)
    const top = backpack.height()
    backpack.emit({ kind: 'previewScroll', delta: 6 } as PageToScene)
    backpack.frame(1 / 60)
    backpack.emit({ kind: 'previewPan', dy: 20 } as PageToScene)
    expect(backpack.height()).toBeCloseTo(top + 0.2, 9)
    settle(backpack)
    expect(backpack.camera()).toBeCloseTo(rangeForFov(fovForRange(TOP, BODY) - STEP, BODY), 6)
    expect(backpack.height()).toBeCloseTo(top + 0.2, 6)
  })

  it('keeps a view the wheel is still bringing out between the heights a drag reaches', async () => {
    const still = await openShop(null)
    still.emit({ kind: 'previewFocus', focus: 'head' } as PageToScene)
    still.frame(0.6)
    still.emit({ kind: 'previewPan', dy: 10000 } as PageToScene)
    const highest = still.height()
    still.emit({ kind: 'previewPan', dy: -10000 } as PageToScene)
    const lowest = still.height()

    const down = await openShop(null)
    down.emit({ kind: 'previewFocus', focus: 'head' } as PageToScene)
    down.frame(0.6)
    expect(down.height()).toBeCloseTo(highest, 9)
    for (let i = 0; i < 2; i++) down.emit({ kind: 'previewScroll', delta: -6 } as PageToScene)
    for (let i = 0; i < 3; i++) down.frame(1 / 60)
    for (let i = 0; i < 3; i++) down.emit({ kind: 'previewPan', dy: -10000 } as PageToScene)
    expect(down.height()).toBeCloseTo(lowest, 9)
    settle(down)
    expect(down.height()).toBeGreaterThanOrEqual(lowest)
    expect(down.height()).toBeLessThanOrEqual(highest)

    const up = await openShop(null)
    up.emit({ kind: 'previewFocus', focus: 'shoes' } as PageToScene)
    up.frame(0.6)
    up.emit({ kind: 'previewPan', dy: -10000 } as PageToScene)
    expect(up.height()).toBeCloseTo(lowest, 9)
    up.emit({ kind: 'previewScroll', delta: -6 } as PageToScene)
    for (let i = 0; i < 3; i++) up.frame(1 / 60)
    for (let i = 0; i < 3; i++) up.emit({ kind: 'previewPan', dy: 10000 } as PageToScene)
    expect(up.height()).toBeCloseTo(highest, 9)
    settle(up)
    expect(up.height()).toBeGreaterThanOrEqual(lowest)
    expect(up.height()).toBeLessThanOrEqual(highest)
  })

  it("ends at the whole body's height when a drag comes while the wheel is zooming all the way out", async () => {
    const backpack = await openShop(null)
    const whole = backpack.height()
    backpack.emit({ kind: 'previewFocus', focus: 'head' } as PageToScene)
    backpack.frame(0.6)
    for (let i = 0; i < 8; i++) backpack.emit({ kind: 'previewScroll', delta: -6 } as PageToScene)
    backpack.frame(1 / 60)
    const before = backpack.height()
    backpack.emit({ kind: 'previewPan', dy: -20 } as PageToScene)
    expect(backpack.height()).toBeCloseTo(before - 0.2, 9)
    settle(backpack)
    expect(backpack.camera()).toBeCloseTo(WIDEST, 6)
    expect(backpack.height()).toBeCloseTo(whole, 6)
  })

  it('moves its view with a drag only while zoomed in, and a category puts it back', async () => {
    const backpack = await openShop(null)
    const whole = backpack.height()
    backpack.emit({ kind: 'previewPan', dy: 40 } as PageToScene)
    expect(backpack.height()).toBe(whole)

    backpack.emit({ kind: 'previewFocus', focus: 'top' } as PageToScene)
    backpack.frame(0.6)
    const top = backpack.height()
    backpack.emit({ kind: 'previewPan', dy: 20 } as PageToScene)
    expect(backpack.height()).toBeCloseTo(top + 0.2, 9)
    backpack.emit({ kind: 'previewPan', dy: 10000 } as PageToScene)
    const highest = backpack.height()
    backpack.emit({ kind: 'previewPan', dy: 10000 } as PageToScene)
    expect(backpack.height()).toBe(highest)
    backpack.emit({ kind: 'previewPan', dy: -10000 } as PageToScene)
    const lowest = backpack.height()
    backpack.emit({ kind: 'previewPan', dy: -10000 } as PageToScene)
    expect(backpack.height()).toBe(lowest)
    expect(lowest).toBeLessThan(whole)

    backpack.emit({ kind: 'previewFocus', focus: 'top' } as PageToScene)
    backpack.frame(0.6)
    expect(backpack.height()).toBeCloseTo(top, 9)
  })

  const close = (preview: { emit: (msg: PageToScene) => void }): void => preview.emit({ kind: 'engineViewport', region: 'avatarPreview', rect: null, dpr: 1 } as PageToScene)
  const open = (preview: { emit: (msg: PageToScene) => void }): void => preview.emit({ kind: 'engineViewport', region: 'avatarPreview', rect: WINDOW, dpr: 1 } as PageToScene)

  it('opens again on its category after it closed with the view the wheel and a drag had left', async () => {
    const backpack = await openShop(null)
    backpack.emit({ kind: 'previewFocus', focus: 'top' } as PageToScene)
    backpack.frame(0.6)
    const top = backpack.height()
    for (let i = 0; i < 2; i++) backpack.emit({ kind: 'previewScroll', delta: 6 } as PageToScene)
    settle(backpack)
    backpack.emit({ kind: 'previewPan', dy: 20 } as PageToScene)
    expect(backpack.camera()).toBeLessThan(TOP)
    expect(backpack.height()).toBeGreaterThan(top)

    close(backpack)
    for (let i = 0; i < 2; i++) backpack.frame(1 / 60)
    open(backpack)
    // the page names its category on every open
    backpack.emit({ kind: 'previewFocus', focus: 'top' } as PageToScene)
    expect(backpack.camera()).toBeCloseTo(TOP, 9)
    expect(backpack.height()).toBeCloseTo(top, 9)
    settle(backpack)
    expect(backpack.camera()).toBeCloseTo(TOP, 9)
    expect(backpack.height()).toBeCloseTo(top, 9)
  })

  it("opens again on its category's framing after it closed while the view was easing to it", async () => {
    const whole = await openShop(null)
    whole.emit({ kind: 'previewFocus', focus: 'head' } as PageToScene)
    whole.frame(0.6)
    const head = whole.height()

    const backpack = await openShop(null)
    backpack.emit({ kind: 'previewFocus', focus: 'head' } as PageToScene)
    backpack.frame(0.3)
    expect(backpack.camera()).toBeGreaterThan(HEAD)
    expect(backpack.camera()).toBeLessThan(BODY)

    close(backpack)
    for (let i = 0; i < 2; i++) backpack.frame(1 / 60)
    open(backpack)
    backpack.emit({ kind: 'previewFocus', focus: 'head' } as PageToScene)
    expect(backpack.camera()).toBeCloseTo(HEAD, 9)
    expect(backpack.height()).toBeCloseTo(head, 9)
    backpack.frame(1 / 60)
    expect(backpack.camera()).toBeCloseTo(HEAD, 9)
    expect(backpack.height()).toBeCloseTo(head, 9)
  })

  it('keeps its view, and the wheel it is still following, when the lobby under it closes', async () => {
    const backpack = await openShop(null, true)
    expect(backpack.camera()).toBeCloseTo(BODY, 9)
    for (let i = 0; i < 2; i++) backpack.emit({ kind: 'previewScroll', delta: 6 } as PageToScene)
    backpack.frame(1 / 60)
    const midway = backpack.camera()
    backpack.emit({ kind: 'engineViewport', region: 'lobby', rect: null, dpr: 1 } as PageToScene)
    expect(backpack.camera()).toBe(midway)
    settle(backpack)
    expect(backpack.camera()).toBeCloseTo(rangeForFov(BACKPACK_FOV.body - 2 * STEP, BODY), 6)

    backpack.emit({ kind: 'previewFocus', focus: 'body' } as PageToScene)
    backpack.frame(0.6)
    expect(backpack.camera()).toBeCloseTo(BODY, 9)
  })

  it('keeps its view through a close and an open before its stage is dropped, until the page names its category', async () => {
    const backpack = await openShop(null)
    backpack.emit({ kind: 'previewScroll', delta: 6 } as PageToScene)
    settle(backpack)
    const zoomed = backpack.camera()
    expect(zoomed).toBeLessThan(BODY)

    close(backpack)
    backpack.frame(1 / 60)
    open(backpack)
    expect(backpack.camera()).toBe(zoomed)
    backpack.emit({ kind: 'previewFocus', focus: 'body' } as PageToScene)
    backpack.frame(0.6)
    expect(backpack.camera()).toBeCloseTo(BODY, 9)
  })

  it("leaves the Shop's stage as its page frames it", async () => {
    const shop = await openShop('catalog')
    const at = shop.height()
    shop.emit({ kind: 'previewScroll', delta: 6 } as PageToScene)
    shop.emit({ kind: 'previewPan', dy: 40 } as PageToScene)
    settle(shop)
    expect(shop.camera()).toBeCloseTo(SHOP_FRAMING.range, 9)
    expect(shop.height()).toBe(at)
    shop.emit({ kind: 'previewZoom', zoom: 2, anchor: 0.5 } as PageToScene)
    expect(shop.camera()).toBeCloseTo(SHOP_FRAMING.range / 2, 9)
  })

  it("zooms the Shop's stage out about the avatar's feet, as far as PREVIEW_MIN_ZOOM, and back in", async () => {
    const shop = await openShop('catalog')
    const at = shop.height()
    shop.emit({ kind: 'previewZoom', zoom: 0.5, anchor: 0.2 } as PageToScene)
    expect(shop.camera()).toBeCloseTo(SHOP_FRAMING.range / 0.5, 9)
    // the view's centre rises with it, so the feet (height 0) stay where the framing shows them
    expect(shop.height() - at).toBeCloseTo(SHOP_FRAMING.centerY / 0.5 - SHOP_FRAMING.centerY, 9)
    shop.emit({ kind: 'previewZoom', zoom: 0.05, anchor: 0.5 } as PageToScene)
    expect(shop.camera()).toBeCloseTo(SHOP_FRAMING.range / PREVIEW_MIN_ZOOM, 9)
    shop.emit({ kind: 'previewZoom', zoom: 1, anchor: 0.5 } as PageToScene)
    expect(shop.camera()).toBeCloseTo(SHOP_FRAMING.range, 9)
    expect(shop.height()).toBeCloseTo(at, 9)
  })
})

describe("the Shop's avatar preview", () => {
  it("eases to Names' framing, a resize midway not snapping it, and back from midway", async () => {
    const shop = await openShop('catalog')
    expect(shop.camera()).toBeCloseTo(SHOP_FRAMING.range, 9)

    shop.emit({ kind: 'previewStage', rect: STAGE, framing: 'names' } as PageToScene)
    shop.frame(0.15) // a quarter of the ease
    const quarter = shop.camera()
    expect(quarter).toBeGreaterThan(SHOP_FRAMING.range)
    expect(quarter).toBeLessThan(SHOP_NAMES_FRAMING.range)
    // the window resized: the same page's stage again, elsewhere, and the ease runs on from where it is, ending
    // when it would have without the resize (a restarted ease would still be under way)
    shop.emit({ kind: 'previewStage', rect: { ...STAGE, x: 10 }, framing: 'names' } as PageToScene)
    expect(shop.camera()).toBe(quarter)
    shop.frame(0.45)
    expect(shop.camera()).toBeCloseTo(SHOP_NAMES_FRAMING.range, 9)

    // back to the catalogue, and to Names again from midway: each ease starts where the camera is
    shop.emit({ kind: 'previewStage', rect: STAGE, framing: 'catalog' } as PageToScene)
    shop.frame(0.15)
    expect(shop.camera()).toBeLessThan(SHOP_NAMES_FRAMING.range)
    expect(shop.camera()).toBeGreaterThan(SHOP_FRAMING.range)
    shop.emit({ kind: 'previewStage', rect: STAGE, framing: 'names' } as PageToScene)
    const turned = shop.camera()
    shop.frame(0.05)
    expect(shop.camera()).toBeGreaterThan(turned)
    expect(shop.camera()).toBeLessThan(SHOP_NAMES_FRAMING.range)
  })

  it('frames the avatar as the catalogue does when the page names no framing', async () => {
    const shop = await openShop('names')
    shop.emit({ kind: 'previewStage', rect: STAGE } as PageToScene)
    shop.frame(0.6)
    expect(shop.camera()).toBeCloseTo(SHOP_FRAMING.range, 9)
  })

  it('over the lobby, frames the catalogue again once its window is back and the page tells its stage again (Lands, and back)', async () => {
    const shop = await openShop('catalog', true)
    expect(shop.camera()).toBeCloseTo(SHOP_FRAMING.range, 9)
    // Lands: the page's avatar window goes, and the lobby's stage is under it again.
    shop.emit({ kind: 'engineViewport', region: 'avatarPreview', rect: null } as PageToScene)
    shop.frame()
    // Back on Wearables: the window alone opens on the whole body (the Backpack's framing), smaller than the catalogue's...
    shop.emit({ kind: 'engineViewport', region: 'avatarPreview', rect: WINDOW, dpr: 1 } as PageToScene)
    shop.frame()
    expect(shop.camera()).toBeCloseTo(BODY, 9)
    // ...so the page tells its stage again, and the catalogue's framing is back.
    shop.emit({ kind: 'previewStage', rect: STAGE, framing: 'catalog' } as PageToScene)
    settle(shop)
    expect(shop.camera()).toBeCloseTo(SHOP_FRAMING.range, 9)
  })

  it('opens on Names in its framing at once, and gives the Backpack its framing back when the stage goes', async () => {
    const shop = await openShop('names')
    expect(shop.camera()).toBeCloseTo(SHOP_NAMES_FRAMING.range, 9)
    shop.emit({ kind: 'previewStage', rect: null } as PageToScene)
    expect(shop.camera()).not.toBeCloseTo(SHOP_NAMES_FRAMING.range, 3)
    shop.emit({ kind: 'previewStage', rect: STAGE, framing: 'names' } as PageToScene)
    expect(shop.camera()).toBeCloseTo(SHOP_NAMES_FRAMING.range, 9)
  })
})

describe("the preview avatar's emote", () => {
  const trigger = (): { id: unknown; at: number } => {
    const shapes = [...ecs.stores.get('AvatarShape')!.values()].filter((shape) => 'expressionTriggerTimestamp' in shape)
    expect(shapes).toHaveLength(1)
    return { id: shapes[0].expressionTriggerId, at: shapes[0].expressionTriggerTimestamp as number }
  }

  it('plays the emote the page asks for, again for every ask, and stops it with an empty trigger', async () => {
    const preview = await openShop('catalog')
    // the avatar has no shape until it wears a look, which this message reads again
    draft.look = { bodyShape: 'urn:decentraland:off-chain:base-avatars:BaseMale', eyes: null, hair: null, skin: null, wearables: [], emotes: [], forceRender: [] }
    preview.emit({ kind: 'previewAvatar', urns: null } as PageToScene)
    const wave = 'urn:decentraland:off-chain:base-emotes:wave'
    preview.emit({ kind: 'previewEmote', urn: wave } as PageToScene)
    const first = trigger()
    expect(first.id).toBe(wave)

    preview.emit({ kind: 'previewEmote', urn: wave } as PageToScene)
    const again = trigger()
    expect(again.id).toBe(wave)
    expect(again.at).toBeGreaterThan(first.at)

    preview.emit({ kind: 'previewEmote', urn: null } as PageToScene)
    const stopped = trigger()
    expect(stopped.id).toBe('')
    expect(stopped.at).toBeGreaterThan(again.at)
  })

  it('asks nothing while no preview is open', async () => {
    const preview = await openShop('catalog')
    preview.emit({ kind: 'engineViewport', region: 'avatarPreview', rect: null, dpr: 1 } as PageToScene)
    for (let i = 0; i < 4; i++) preview.frame()
    expect(() => preview.emit({ kind: 'previewEmote', urn: 'urn:x' } as PageToScene)).not.toThrow()
    expect([...ecs.stores.get('AvatarShape')!.values()].filter((shape) => 'expressionTriggerId' in shape)).toEqual([])
  })
})

describe("the Shop's avatar nametag", () => {
  it("puts the page's tag on the preview avatar at the design's size, once per change, and takes it away with the stage", async () => {
    const shop = await openShop('names')
    const set = vi.fn()
    api.setAvatarShapeNametag = set
    shop.frame()
    // nothing asked yet, and a fresh avatar has no tag to take away
    expect(set).not.toHaveBeenCalled()

    shop.emit({ kind: 'previewNametag', nametag: { name: 'Ada', claimed: true } } as PageToScene)
    shop.frame()
    shop.frame()
    expect(set.mock.calls).toEqual([[expect.any(Number), { name: 'Ada', claimed: true, scale: SHOP_NAMETAG_SCALE }]])
    const avatar = set.mock.calls[0][0]

    const red = { r: 1, g: 0, b: 0 }
    shop.emit({ kind: 'previewNametag', nametag: { name: 'Ada', claimed: false, color: red } } as PageToScene)
    shop.frame()
    expect(set).toHaveBeenLastCalledWith(avatar, { name: 'Ada', claimed: false, color: red, scale: SHOP_NAMETAG_SCALE })

    // the page takes it away
    shop.emit({ kind: 'previewNametag', nametag: null } as PageToScene)
    shop.frame()
    expect(set).toHaveBeenLastCalledWith(avatar, null)
    expect(set).toHaveBeenCalledTimes(3)

    // and the stage going takes it away, though the page still asks for it
    shop.emit({ kind: 'previewNametag', nametag: { name: 'Ada', claimed: true } } as PageToScene)
    shop.frame()
    shop.emit({ kind: 'previewStage', rect: null } as PageToScene)
    shop.frame()
    expect(set).toHaveBeenLastCalledWith(avatar, null)
    expect(set).toHaveBeenCalledTimes(5)

    // and the stage coming back puts it on again
    shop.emit({ kind: 'previewStage', rect: STAGE, framing: 'names' } as PageToScene)
    shop.frame()
    expect(set).toHaveBeenLastCalledWith(avatar, { name: 'Ada', claimed: true, scale: SHOP_NAMETAG_SCALE })
    expect(set).toHaveBeenCalledTimes(6)
  })

  it('puts the tag on a new preview avatar again, and asks nothing of the one that went', async () => {
    const shop = await openShop('names')
    const set = vi.fn()
    api.setAvatarShapeNametag = set
    shop.emit({ kind: 'previewNametag', nametag: { name: 'Ada', claimed: true } } as PageToScene)
    shop.frame()
    const first = set.mock.calls[0][0]

    // the preview closes and opens again: another avatar, the last one gone with its tag
    shop.emit({ kind: 'engineViewport', region: 'avatarPreview', rect: null, dpr: 1 } as PageToScene)
    for (let i = 0; i < 4; i++) shop.frame()
    shop.emit({ kind: 'engineViewport', region: 'avatarPreview', rect: WINDOW, dpr: 1 } as PageToScene)
    shop.frame()
    shop.frame()
    const [avatar, tag] = set.mock.lastCall!
    expect(avatar).not.toBe(first)
    expect(tag).toEqual({ name: 'Ada', claimed: true, scale: SHOP_NAMETAG_SCALE })
    expect(set.mock.calls.filter(([entity, sent]) => entity === first && sent === null)).toEqual([])
  })

  it('takes the tag off an avatar that is replaced while it wears one, and puts it on the new one', async () => {
    const shop = await openShop('names')
    const set = vi.fn()
    api.setAvatarShapeNametag = set
    shop.emit({ kind: 'previewNametag', nametag: { name: 'Ada', claimed: true } } as PageToScene)
    shop.frame()
    const first = set.mock.calls[0][0]

    // the stage rebuilt in one step (another page's region): the avatar changes with no frame between, as a swap
    // to a standby does, so the one before may still be there to show the tag
    shop.emit({ kind: 'engineViewport', region: 'signin', rect: WINDOW, dpr: 1 } as PageToScene)
    shop.frame()
    const tag = { name: 'Ada', claimed: true, scale: SHOP_NAMETAG_SCALE }
    expect(set.mock.calls.slice(1)).toEqual([
      [first, null],
      [expect.any(Number), tag]
    ])
    const second = set.mock.lastCall![0]
    expect(second).not.toBe(first)

    // rebuilt again, a third avatar: the tag leaves the second for it, and the first is asked nothing more
    shop.emit({ kind: 'engineViewport', region: 'avatarPreview', rect: WINDOW, dpr: 1 } as PageToScene)
    shop.frame()
    expect(set.mock.calls.slice(3)).toEqual([
      [second, null],
      [expect.any(Number), tag]
    ])
    expect(set.mock.calls.filter(([entity]) => entity === first)).toHaveLength(2)

    // an avatar that wore no tag has none to give back
    shop.emit({ kind: 'previewNametag', nametag: null } as PageToScene)
    shop.frame()
    const calls = set.mock.calls.length
    shop.emit({ kind: 'engineViewport', region: 'signin', rect: WINDOW, dpr: 1 } as PageToScene)
    shop.frame()
    expect(set.mock.calls.length).toBe(calls)
  })

  it('swaps the tag to another avatar that stays, and swapped back as the page clears the name leaves neither tagged', async () => {
    const { deliverNametag } = await import('../../bridge-scene/src/domains/avatarPreview')
    type Told = Parameters<typeof deliverNametag>[0]
    const [a, b] = [700, 701] as Parameters<typeof deliverNametag>[1][]
    const ada = { name: 'Ada', claimed: true }
    const worn = new Map<number, unknown>()
    const sent: [number, unknown][] = []
    const send = (entity: number, nametag: unknown): void => {
      sent.push([entity, nametag])
      if (nametag == null) worn.delete(entity)
      else worn.set(entity, nametag)
    }
    const tagOf = (nametag: typeof ada | null): string => (nametag == null ? '' : JSON.stringify(nametag))
    let told: Told = null
    const tell = (avatar: typeof a, nametag: typeof ada | null): void => {
      told = deliverNametag(told, avatar, nametag, tagOf(nametag), send)
    }
    const tag = { ...ada, scale: SHOP_NAMETAG_SCALE }

    tell(a, ada)
    expect(sent).toEqual([[a, tag]])
    // the stage swaps to b, Ada still wanted: a gives it back before b gets it
    tell(b, ada)
    expect(sent.slice(1)).toEqual([
      [a, null],
      [b, tag]
    ])
    // swapped back to a in the same tick as the page clears the name: b gives it back, a has none to give
    tell(a, null)
    expect(sent.slice(3)).toEqual([[b, null]])
    expect([...worn.keys()]).toEqual([])
    // nothing more while nothing changes
    tell(a, null)
    expect(sent).toHaveLength(4)
  })

  it('asks nothing of a runtime that predates the call', async () => {
    const shop = await openShop('names')
    delete api.setAvatarShapeNametag
    shop.emit({ kind: 'previewNametag', nametag: { name: 'Ada', claimed: true } } as PageToScene)
    expect(() => shop.frame()).not.toThrow()
  })
})

describe("the outfit pictures' queues", () => {
  const LOOK = { bodyShape: 'urn:decentraland:off-chain:base-avatars:BaseFemale', eyes: null, hair: null, skin: null, wearables: [], forceRender: [] }
  const LOADING_FINISHED = 4

  async function openBackpack() {
    const preview = await openShop('catalog')
    const consoleCommand = vi.fn(async (_command: string, _args: string[]) => 'PNG')
    api.consoleCommand = consoleCommand
    const { captureAvatarThumbnail, renderOutfitPicture } = await import('../../bridge-scene/src/domains/avatarPreview')
    const frames = async (count: number): Promise<void> => {
      for (let i = 0; i < count; i++) {
        preview.frame()
        await new Promise((resolve) => setTimeout(resolve, 0))
      }
    }
    /** The avatars put up off screen, in order: the Backpack's own has no shape here (no look is known). */
    const offScreen = (): number[] => [...ecs.stores.get('AvatarShape')!.keys()]
    const loaded = (avatar: number): void => {
      ecs.stores.get('AssetLoadLoadingState')!.set(avatar, [{ timestamp: 1, currentState: LOADING_FINISHED }] as never)
    }
    return { consoleCommand, captureAvatarThumbnail, renderOutfitPicture, frames, offScreen, loaded }
  }

  it("takes the Backpack's picture while an outfit is still loading off screen", async () => {
    const { consoleCommand, captureAvatarThumbnail, renderOutfitPicture, frames, offScreen } = await openBackpack()
    void renderOutfitPicture(LOOK as never)
    await frames(2)
    expect(offScreen()).toHaveLength(1)

    const picture = captureAvatarThumbnail()
    await frames(8)
    expect(consoleCommand.mock.calls).toEqual([['texture_camera_screenshot', ['13', '480']]])
    expect(await picture).toBe('data:image/png;base64,PNG')
  })

  it('pictures one outfit at a time off screen', async () => {
    const { consoleCommand, renderOutfitPicture, frames, offScreen, loaded } = await openBackpack()
    const first = renderOutfitPicture(LOOK as never)
    void renderOutfitPicture(LOOK as never)
    await frames(8)
    expect(offScreen()).toHaveLength(1)

    loaded(offScreen()[0])
    await frames(60)
    expect(await first).toBe('data:image/png;base64,PNG')
    expect(consoleCommand.mock.calls).toEqual([['texture_camera_screenshot', ['14', '480']]])
    expect(offScreen()).toHaveLength(2)
  })

  it('asks for no image effects on the preview camera and on a picture camera, set before each camera is', async () => {
    const { captureAvatarThumbnail, frames } = await openBackpack()
    const shown = ecs.effectsAtCamera.length
    expect(shown).toBeGreaterThan(0)
    expect(ecs.effectsAtCamera).toEqual(Array(shown).fill({ tonemapping: 1 }))

    void captureAvatarThumbnail()
    await frames(2)
    expect(ecs.effectsAtCamera).toEqual(Array(shown + 1).fill({ tonemapping: 1 }))
  })
})

describe("the Shop's stage image", () => {
  it("draws the night stage behind the avatar for the holiday theme, and the Shop's own otherwise", async () => {
    const { shopStageImageFor } = await import('../../bridge-scene/src/domains/avatarPreview')
    expect(shopStageImageFor('holidays')).toBe('images/shop-stage-holidays.jpg')
    expect(shopStageImageFor(undefined)).toBe('images/shop-stage.jpg')
  })

  it("draws the very file the page draws around it, so the avatar's window shows no seam", () => {
    const scene = (file: string): Buffer => readFileSync(resolve(process.cwd(), 'bridge-scene/images', file))
    const page = (file: string): Buffer => readFileSync(resolve(process.cwd(), '../../../../library/ui/apps/shop/assets', file))
    expect(scene('shop-stage.jpg').equals(page('stage.jpg'))).toBe(true)
    expect(scene('shop-stage-holidays.jpg').equals(page('stage-holidays.jpg'))).toBe(true)
  })
})
