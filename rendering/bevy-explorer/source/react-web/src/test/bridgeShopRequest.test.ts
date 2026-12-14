import { describe, it, expect, vi, beforeEach } from 'vitest'
import type { PageToScene, SceneToPage } from '@explorer-core/engine/protocol'
import type { ShopRequest } from '@explorer-core/engine/generated'

const api = vi.hoisted(() => ({
  getShopRequestStream: vi.fn() as ReturnType<typeof vi.fn> | undefined,
  setShopRequestRefused: vi.fn(),
  setUiFocus: vi.fn(),
  getInputBindings: vi.fn(async () => ({ bindings: [], defaults: [] }))
}))
const relay = vi.hoisted(() => vi.fn())
vi.mock('../../bridge-scene/src/bevy-api', () => ({ BevyApi: api }))
vi.mock('../../bridge-scene/src/system-helpers', () => ({ relay }))

type Handlers = Map<string, (msg: PageToScene) => void>

function ctx(): { sent: SceneToPage[]; handlers: Handlers; ctx: { send: (msg: SceneToPage) => void; on: (kind: string, handler: unknown) => void; push: () => void } } {
  const sent: SceneToPage[] = []
  const handlers: Handlers = new Map()
  return { sent, handlers, ctx: { send: (msg) => sent.push(msg), on: (kind, handler) => handlers.set(kind, handler as never), push: vi.fn() } }
}

const FOCUS = { kind: 'uiFocus', ui: true, text: false, scroll: false, covered: true } as const

describe('bridge scene: the shop request domain', () => {
  beforeEach(() => {
    relay.mockClear()
    api.getShopRequestStream = vi.fn()
    api.setShopRequestRefused.mockClear()
    api.setUiFocus.mockClear()
  })

  it("relays the engine's request to the page and the page's refusal to the engine", async () => {
    const { registerShopRequest } = await import('../../bridge-scene/src/domains/shopRequest')
    const { sent, handlers, ctx: c } = ctx()
    registerShopRequest(c as never)
    const engine = relay.mock.calls.at(-1)![2] as (request: ShopRequest) => void
    engine({ id: 5, section: 'names' })
    expect(sent).toEqual([{ kind: 'shopRequest', id: 5, section: 'names' }])
    handlers.get('shopRequestRefused')!({ kind: 'shopRequestRefused', id: 5, reason: 'busy' })
    expect(api.setShopRequestRefused.mock.calls).toEqual([[{ id: 5, reason: 'busy' }]])
  })

  it('does nothing on an engine without the stream', async () => {
    api.getShopRequestStream = undefined
    const { registerShopRequest } = await import('../../bridge-scene/src/domains/shopRequest')
    const { handlers, ctx: c } = ctx()
    registerShopRequest(c as never)
    expect(relay).not.toHaveBeenCalled()
    expect(handlers.size).toBe(0)
  })
})

describe('bridge scene: the menu page an engine is told', () => {
  it('is the Shop only for an engine that takes shop requests', async () => {
    const { menuTheEngineKnows } = await import('../../bridge-scene/src/domains/shopRequest')
    api.getShopRequestStream = vi.fn()
    expect(menuTheEngineKnows('Shop')).toBe('Shop')
    api.getShopRequestStream = undefined
    expect(menuTheEngineKnows('Shop')).toBeNull()
    expect(menuTheEngineKnows('Map')).toBe('Map')
    expect(menuTheEngineKnows(null)).toBeNull()
  })
})

describe('bridge scene: the uiFocus relay and the Shop page', () => {
  beforeEach(() => {
    api.getShopRequestStream = vi.fn()
    api.setUiFocus.mockClear()
  })

  async function focusRelay(): Promise<(msg: PageToScene) => void> {
    const { registerBindings } = await import('../../bridge-scene/src/domains/bindings')
    const { handlers, ctx: c } = ctx()
    registerBindings(c as never)
    return handlers.get('uiFocus')!
  }

  it('names the Shop to an engine that takes shop requests', async () => {
    const relayFocus = await focusRelay()
    relayFocus({ ...FOCUS, menu: 'Shop' })
    expect(api.setUiFocus).toHaveBeenLastCalledWith({ ui: true, text: false, scroll: false, covered: true, menu: 'Shop' })
  })

  it('reports no menu page for the Shop to an engine that predates it, and other pages as they are', async () => {
    api.getShopRequestStream = undefined
    const relayFocus = await focusRelay()
    relayFocus({ ...FOCUS, menu: 'Shop' })
    expect(api.setUiFocus).toHaveBeenLastCalledWith({ ui: true, text: false, scroll: false, covered: true, menu: null })
    relayFocus({ ...FOCUS, menu: 'Map' })
    expect(api.setUiFocus).toHaveBeenLastCalledWith({ ui: true, text: false, scroll: false, covered: true, menu: 'Map' })
  })
})
