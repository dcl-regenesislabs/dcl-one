import { describe, expect, it, vi } from 'vitest'
import type { Ctx } from '../../bridge-scene/src/bridge'
import type { HoverEntry } from '../../bridge-scene/src/bevy-api'
import type { HoverAction, ProximityTip, SceneToPage } from '@explorer-core/engine/protocol'

// The streams' item handlers, by stream name, as the domains hand them to `relay`.
const streams = vi.hoisted(() => new Map<string, (ev: unknown) => void>())
vi.mock('../../bridge-scene/src/system-helpers', () => ({
  relay: (name: string, _open: unknown, onItem: (ev: unknown) => void) => streams.set(name, onItem)
}))
vi.mock('../../bridge-scene/src/bevy-api', () => ({ BevyApi: {} }))
// A camera at the origin looking down +Z on a 1000 x 500 canvas: a point straight ahead projects.
vi.mock('../../bridge-scene/node_modules/@dcl/sdk/ecs.js', () => ({
  engine: { CameraEntity: 2, RootEntity: 0 },
  PointerEventType: { PET_UP: 0, PET_DOWN: 1 },
  PointerLock: { getOrNull: () => null },
  Transform: { getOrNull: () => ({ position: { x: 0, y: 0, z: 0 }, rotation: { x: 0, y: 0, z: 0, w: 1 } }) },
  UiCanvasInformation: { getOrNull: () => ({ width: 1000, height: 500 }) }
}))

const { registerPointer } = await import('../../bridge-scene/src/domains/pointer')
const { registerProximity } = await import('../../bridge-scene/src/domains/proximity')

const PET_DOWN = 1
const IA_POINTER = 0

/** A press entry on the pointer button, as the engine's streams carry it. */
function entry(info: Partial<NonNullable<HoverEntry['eventInfo']>>, enabled = true): HoverEntry {
  return {
    enabled,
    eventType: PET_DOWN,
    interactionType: null,
    eventInfo: {
      button: IA_POINTER,
      hoverText: null,
      maxDistance: null,
      showFeedback: null,
      showHighlight: null,
      maxPlayerDistance: null,
      priority: null,
      maxCameraDistance: null,
      ...info
    }
  }
}

/** Both pointer domains on a fake bridge: what they sent, and one frame of their systems. */
function bridge(): { sent: SceneToPage[]; frame: () => void } {
  const sent: SceneToPage[] = []
  const systems: Array<(dt: number) => void> = []
  const ctx: Ctx = { send: (m) => sent.push(m), on: () => undefined, push: (system) => systems.push(system) }
  registerPointer(ctx)
  registerProximity(ctx)
  return { sent, frame: () => systems.forEach((system) => system(1 / 30)) }
}

function hovered(sent: SceneToPage[]): HoverAction[] | undefined {
  return sent.filter((m) => m.kind === 'hover').at(-1)?.actions
}

function tips(sent: SceneToPage[]): ProximityTip[] | undefined {
  return sent.filter((m) => m.kind === 'proximity').at(-1)?.tips
}

const hover = (actions: HoverEntry[]): void => streams.get('hover')!({ entered: true, targetType: 0, actions })
const near = (entity: number, actions: HoverEntry[]): void =>
  streams.get('proximity')!({ entered: true, entity, entityPosition: { x: 0, y: 0, z: 5 }, actions })

describe('prompts of the entity under the cursor (bridge)', () => {
  it('sends no prompt for an entry whose hover text is empty', () => {
    const b = bridge()
    hover([entry({ hoverText: '', maxDistance: 4 })])
    expect(hovered(b.sent)).toEqual([])
  })

  it('sends no "Get closer" prompt for an out-of-reach entry whose hover text is empty', () => {
    const b = bridge()
    hover([entry({ hoverText: '', maxDistance: 4 }, false)])
    expect(hovered(b.sent)).toEqual([])
  })

  it('keeps the other entries of an entity that also has an empty one', () => {
    const b = bridge()
    hover([entry({ hoverText: '' }), entry({ hoverText: 'Craft', button: 1 })])
    expect(hovered(b.sent)).toEqual([{ button: 1, text: 'Craft', enabled: true, tooFarReason: undefined }])
  })

  it('reads "Interact" for an entry with no hover text', () => {
    const b = bridge()
    hover([entry({ hoverText: null })])
    expect(hovered(b.sent)).toMatchObject([{ text: 'Interact' }])
  })

  it('reads "Interact" on the primary button for an entry with no event info', () => {
    const b = bridge()
    hover([{ ...entry({}), eventInfo: null }])
    expect(hovered(b.sent)).toEqual([{ button: 1, text: 'Interact', enabled: true, tooFarReason: undefined }])
  })

  // Only the empty string asks for no prompt: any other text is shown as the scene wrote it.
  it('keeps the prompt of an entry whose hover text is only spaces', () => {
    const b = bridge()
    hover([entry({ hoverText: '  ' })])
    expect(hovered(b.sent)).toMatchObject([{ button: IA_POINTER, text: '  ', enabled: true }])
  })
})

describe('prompts of the entities in range (bridge)', () => {
  it('sends no tip for an entity whose only entry has an empty hover text', () => {
    const b = bridge()
    near(7, [entry({ hoverText: '' })])
    b.frame()
    // the page starts with no tips, so there is nothing to tell it
    expect(b.sent.filter((m) => m.kind === 'proximity')).toEqual([])
  })

  it('sends a tip reading "Interact" for an entry with no event info', () => {
    const b = bridge()
    near(7, [{ ...entry({}), eventInfo: null }])
    b.frame()
    expect(tips(b.sent)).toEqual([{ id: 7, x: 500, y: 250, actions: [{ button: 1, text: 'Interact', enabled: true }] }])
  })

  it('leaves the empty entry out of a tip that has other entries', () => {
    const b = bridge()
    near(7, [entry({ hoverText: '' }), entry({ hoverText: 'Sit', button: 1 }), entry({ hoverText: null, button: 2 })])
    b.frame()
    expect(tips(b.sent)).toEqual([
      {
        id: 7,
        x: 500,
        y: 250,
        actions: [
          { button: 1, text: 'Sit', enabled: true },
          { button: 2, text: 'Interact', enabled: true }
        ]
      }
    ])
  })
})
