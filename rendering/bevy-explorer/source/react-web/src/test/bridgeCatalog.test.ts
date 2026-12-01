import { describe, it, expect, vi, beforeEach } from 'vitest'
import type { Ctx } from '../../bridge-scene/src/bridge'
import type { PageToScene, SceneToPage } from '@explorer-core/engine/protocol'

const http = vi.hoisted(() => ({
  catalystBase: vi.fn(async () => 'https://peer.test'),
  getJson: vi.fn(async (_url: string): Promise<unknown> => undefined)
}))
const player = vi.hoisted(() => ({ current: { userId: '0xme' } as { userId: string } | null }))
vi.mock('../../bridge-scene/src/http', () => http)
vi.mock('../../bridge-scene/src/domains/avatarDraft', () => ({ currentLook: () => null, editLook: () => {} }))
vi.mock('../../bridge-scene/src/domains/marketplace', () => ({ resolveShopUrls: async () => new Map() }))
vi.mock('../../bridge-scene/src/identity', () => ({ identity: { onChange: () => {} } }))
vi.mock('../../bridge-scene/node_modules/@dcl/sdk/players/index.js', () => ({ getPlayer: () => player.current }))

const { registerCatalog } = await import('../../bridge-scene/src/domains/catalog')

type Handler = (msg: PageToScene) => Promise<void>

function start(): { sent: SceneToPage[]; ask: (msg: PageToScene) => Promise<void> } {
  const sent: SceneToPage[] = []
  const handlers = new Map<string, Handler>()
  const ctx = { send: (m: SceneToPage) => sent.push(m), on: (kind: string, h: Handler) => handlers.set(kind, h), push: () => {} } as unknown as Ctx
  registerCatalog(ctx)
  return { sent, ask: async (msg) => handlers.get(msg.kind)?.(msg) }
}

const query = { kind: 'catalogQuery', catalog: 'wearables', page: 0, pageSize: 16, requestId: 3 } as const

beforeEach(() => {
  vi.clearAllMocks()
  http.catalystBase.mockImplementation(async () => 'https://peer.test')
  player.current = { userId: '0xme' }
})

describe('bridge catalog page', () => {
  it('a failed catalyst request answers a failed page, not an empty one', async () => {
    http.getJson.mockRejectedValueOnce(new Error('503'))
    const { sent, ask } = start()
    await ask(query)
    expect(sent).toEqual([{ kind: 'catalogPage', catalog: 'wearables', items: [], total: 0, failed: true, requestId: 3 }])
  })

  it('a catalyst that cannot be reached answers a failed page', async () => {
    http.catalystBase.mockRejectedValueOnce(new Error('no realm'))
    const { sent, ask } = start()
    await ask(query)
    expect(sent).toEqual([{ kind: 'catalogPage', catalog: 'wearables', items: [], total: 0, failed: true, requestId: 3 }])
  })

  it('with no player yet the page is failed: the inventory was never read', async () => {
    player.current = null
    const { sent, ask } = start()
    await ask(query)
    expect(http.getJson).not.toHaveBeenCalled()
    expect(sent).toEqual([{ kind: 'catalogPage', catalog: 'wearables', items: [], total: 0, failed: true, requestId: 3 }])
  })

  it('an empty category that loaded is an empty page that did not fail', async () => {
    http.getJson.mockResolvedValueOnce({ elements: [], totalAmount: 0 })
    const { sent, ask } = start()
    await ask(query)
    expect(sent).toEqual([{ kind: 'catalogPage', catalog: 'wearables', items: [], total: 0, failed: false, requestId: 3 }])
  })
})
