import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { Ctx } from '../../bridge-scene/src/bridge'
import type { PreviewCollection, SelfPreviewEvent, SelfPreviewOptions } from '@explorer-core/engine/generated'
import type { PageToScene, SceneToPage } from '@explorer-core/engine/protocol'

const http = vi.hoisted(() => {
  class HttpError extends Error {
    constructor(
      readonly status: number,
      readonly body: string,
      statusText?: string
    ) {
      super(`HTTP ${status}: ${statusText ?? body}`)
    }
  }
  return {
    HttpError,
    getJson: vi.fn<(url: string) => Promise<unknown>>(),
    signedBody: vi.fn<(url: string) => Promise<unknown>>()
  }
})
const host = vi.hoisted(() => ({ builder: 'https://builder.example' }))
vi.mock('../../bridge-scene/src/http', () => ({
  HttpError: http.HttpError,
  catalystBase: async () => 'https://catalyst.example',
  serviceBase: async (name: string) => {
    if (name !== 'builderApi') throw new Error(name)
    return host.builder
  },
  getJson: (url: string) => http.getJson(url),
  signedBody: (url: string) => http.signedBody(url)
}))
type Api = {
  getSelfPreview?: () => Promise<SelfPreviewOptions>
  setPreviewCollection?: (collection: PreviewCollection) => Promise<void>
  getSelfPreviewEventStream?: () => Promise<AsyncIterable<SelfPreviewEvent>>
}
const api = vi.hoisted(() => ({ BevyApi: {} as Api }))
vi.mock('../../bridge-scene/src/bevy-api', () => api)
const streams = vi.hoisted(() => ({ open: null as null | (() => Promise<AsyncIterable<unknown>>), onItem: null as null | ((item: unknown) => Promise<void>) }))
vi.mock('../../bridge-scene/src/system-helpers', () => ({
  relay: (_name: string, open: () => Promise<AsyncIterable<unknown>>, onItem: (item: unknown) => Promise<void>) => {
    streams.open = open
    streams.onItem = onItem
  }
}))
vi.mock('../../bridge-scene/src/domains/marketplace', () => ({ resolveShopUrls: async () => new Map() }))
vi.mock('../../bridge-scene/src/domains/avatarDraft', () => ({ currentLook: () => null, editLook: () => {} }))
const account = vi.hoisted(() => ({ listeners: [] as Array<() => void> }))
vi.mock('../../bridge-scene/src/identity', () => ({
  identity: {
    onChange: (listener: () => void) => {
      account.listeners.push(listener)
    }
  }
}))
vi.mock('../../bridge-scene/node_modules/@dcl/sdk/players/index.js', () => ({ getPlayer: () => ({ userId: '0xme', emotes: [] }) }))
vi.mock('~system/RestrictedActions', () => ({ triggerEmote: async () => {} }))

const NONE: SelfPreviewOptions = { active: false, builderCollections: [], wearables: [], emotes: [], skipped: [] }
const C1 = '11111111-1111-4111-8111-111111111111'
const C2 = '22222222-2222-4222-8222-222222222222'
const ITEM_A = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'
const ITEM_B = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb'
const ITEM_E = 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee'
const BUILDER = 'https://builder.example'
const IN_TEN_MINUTES = new Date(Date.now() + 10 * 60 * 1000).toISOString()

const wearable = (id: string, name: string, category = 'hat', extra: Record<string, string> = {}) => ({
  id,
  name,
  type: 'wearable',
  rarity: null,
  thumbnail: 'thumbnail.png',
  contents: { 'model.glb': 'bafymodel', 'thumbnail.png': 'bafythumb', ...extra },
  data: { category, representations: [{ bodyShapes: ['urn:decentraland:off-chain:base-avatars:BaseMale'], mainFile: 'model.glb', contents: ['model.glb'] }] }
})
const emote = (id: string) => ({
  id,
  name: 'Wave Draft',
  type: 'emote',
  rarity: 'rare',
  thumbnail: 'thumbnail.png',
  contents: { 'male/anim.glb': 'bafyanim', 'thumbnail.png': 'bafythumb', 'sound.ogg': 'bafysound' },
  data: { category: 'dance', loop: true, tags: ['x'], representations: [{ bodyShapes: ['urn:b'], mainFile: 'male/anim.glb', contents: ['male/anim.glb'] }] }
})

type Reply = unknown | InstanceType<typeof http.HttpError>
function builderAnswers(answers: Record<string, Reply | Reply[]>): void {
  http.signedBody.mockImplementation(async (url: string) => {
    const path = url.replace(host.builder, '')
    const entry = answers[path]
    const answer = Array.isArray(entry) ? entry.shift() : entry
    if (answer instanceof http.HttpError) throw answer
    if (answer === undefined) throw new http.HttpError(500, '')
    return answer
  })
}
const listing = (...items: unknown[]) => ({ ok: true, data: items })
const grant = (token: string, expiresAt = IN_TEN_MINUTES) => ({ ok: true, data: { grant: token, collectionId: 'x', expiresAt } })
const err = (status: number) => new http.HttpError(status, 'secret body')

const registered: PreviewCollection[] = []

await Promise.all([
  import('../../bridge-scene/src/domains/builderPreview'),
  import('../../bridge-scene/src/domains/wearables'),
  import('../../bridge-scene/src/domains/emotes')
])

async function load(options: SelfPreviewOptions) {
  vi.resetModules()
  account.listeners.length = 0
  // as the engine answers: any launch list makes the session active
  const active = options.builderCollections.length + options.wearables.length + options.emotes.length > 0
  api.BevyApi.getSelfPreview = async () => ({ ...options, active })
  api.BevyApi.setPreviewCollection = async (collection) => {
    registered.push(collection)
  }
  return {
    builder: await import('../../bridge-scene/src/domains/builderPreview'),
    wearables: await import('../../bridge-scene/src/domains/wearables'),
    emotes: await import('../../bridge-scene/src/domains/emotes'),
    catalog: await import('../../bridge-scene/src/domains/catalog'),
    selfPreview: await import('../../bridge-scene/src/domains/selfPreview')
  }
}

function ctxFor(register: (ctx: Ctx) => void) {
  const sent: SceneToPage[] = []
  const handlers = new Map<string, Array<(message: PageToScene) => unknown>>()
  const systems: Array<(dt: number) => void> = []
  register({
    send: (message) => {
      sent.push(message)
    },
    on: (kind, handler) => {
      handlers.set(kind, [...(handlers.get(kind) ?? []), handler as (message: PageToScene) => unknown])
    },
    push: (system) => {
      systems.push(system)
    }
  })
  return {
    sent,
    systems,
    ask: async (kind: PageToScene['kind'], message: Partial<PageToScene> = {}) => {
      await Promise.all((handlers.get(kind) ?? []).map(async (h) => await h({ ...message, kind } as PageToScene)))
    }
  }
}

beforeEach(() => {
  http.getJson.mockReset()
  http.signedBody.mockReset()
  registered.length = 0
  host.builder = BUILDER
  vi.spyOn(console, 'error').mockImplementation(() => {})
  vi.spyOn(console, 'warn').mockImplementation(() => {})
})

describe('mapping builder items', () => {
  it('fills the wearable fields the engine requires and names the draft by its item id', async () => {
    const { builder } = await load(NONE)
    const mapped = builder.mapItem(wearable(ITEM_A.toUpperCase(), 'Hat'), `${BUILDER}/v1/storage/preview/g1/contents/`)
    expect(mapped?.item.id).toBe(ITEM_A)
    expect(mapped?.draft.urn).toBe(`urn:decentraland:off-chain:builder-preview:${ITEM_A}`)
    const metadata = JSON.parse(mapped!.item.metadata)
    expect(metadata.data).toMatchObject({ category: 'hat', tags: [], hides: [], replaces: [] })
    expect(metadata.data.representations[0]).toMatchObject({ overrideHides: [], overrideReplaces: [], contents: ['model.glb'] })
    expect(mapped?.draft.def.thumbnailUrl).toBe(`${BUILDER}/v1/storage/preview/g1/contents/bafythumb`)
    expect(mapped?.draft.isSmart).toBe(false)
  })

  it('wraps emote data as emoteDataADR74 and adds the first audio file to each representation', async () => {
    const { builder } = await load(NONE)
    const metadata = JSON.parse(builder.mapItem(emote(ITEM_E), 'p/')!.item.metadata)
    expect(metadata.emoteDataADR74).toEqual({
      category: 'dance',
      loop: true,
      tags: ['x'],
      representations: [{ bodyShapes: ['urn:b'], mainFile: 'male/anim.glb', contents: ['male/anim.glb', 'sound.ogg'] }]
    })
    expect(metadata.data).toBeUndefined()
  })

  it('leaves out items the engine cannot load', async () => {
    const { builder } = await load(NONE)
    expect(builder.mapItem({ ...wearable(ITEM_A, 'x'), contents: {} }, 'p/')).toBeNull()
    expect(builder.mapItem({ ...wearable(ITEM_A, 'x'), data: { category: 'hat', representations: [] } }, 'p/')).toBeNull()
    expect(builder.mapItem(wearable('not-a-uuid', 'x'), 'p/')).toBeNull()
    expect(builder.mapItem(wearable(ITEM_A, 'x', 'hat', { 'bad.png': '../x' }), 'p/')).toBeNull()
    expect(builder.mapItem({ ...wearable(ITEM_A, 'x'), type: 'other' }, 'p/')).toBeNull()
  })

  it('tells a smart wearable by its scene.json', async () => {
    const { builder } = await load(NONE)
    expect(builder.mapItem(wearable(ITEM_A, 'x', 'hat', { 'male/scene.json': 'bafyscene' }), 'p/')?.draft.isSmart).toBe(true)
  })

  it('maps statuses to failures', async () => {
    const { builder } = await load(NONE)
    expect([401, 403, 404, 500, 0].map(builder.listingFailure)).toEqual(['no-access', 'no-access', 'not-found', 'unavailable', 'unavailable'])
    const upstream = [404, 405, 403, 401, 429, 503].map((status) => builder.mintFailure(status, 'https://builder-api.decentraland.org/'))
    expect(upstream).toEqual(['no-grants', 'no-grants', 'no-access', 'unavailable', 'unavailable', 'unavailable'])
    expect([404, 405].map((status) => builder.mintFailure(status, BUILDER))).toEqual(['unavailable', 'unavailable'])
  })

  it('keeps every ordinary item of a 400-item collection, and leaves out one over the engine bounds', async () => {
    const { builder } = await load(NONE)
    const id = (n: number) => `${n.toString(16).padStart(8, '0')}-aaaa-4aaa-8aaa-aaaaaaaaaaaa`
    const items = Array.from({ length: 400 }, (_, n) => ({ ...wearable(id(n), 'Hat'), description: 'é'.repeat(600) }))
    builderAnswers({ [`/v1/collections/${C1}/items`]: listing(...items), [`/v1/collections/${C1}/preview-grant`]: grant('g1') })
    await builder.loadBuilderCollections([C1])
    expect(registered[0].items).toHaveLength(400)
    expect(builder.mapItem({ ...wearable(ITEM_A, 'x'), description: 'é'.repeat(33 * 1024) }, 'p/')).toBeNull()
    expect(builder.mapItem(wearable(ITEM_A, 'x', 'hat', { [`${'é'.repeat(257)}.png`]: 'bafy' }), 'p/')).toBeNull()
  })
})

describe('loading builder collections', () => {
  it('registers each collection in launch order and skips one that fails', async () => {
    const { selfPreview } = await load({ ...NONE, builderCollections: [C1, C2] })
    builderAnswers({
      [`/v1/collections/${C1}/items`]: listing(wearable(ITEM_A, 'Hat')),
      [`/v1/collections/${C1}/preview-grant`]: grant('g1'),
      [`/v1/collections/${C2}/items`]: err(403)
    })
    const { sent, ask } = ctxFor(selfPreview.registerSelfPreview)
    await ask('hello')
    expect(registered.map((c) => [c.collectionId, c.baseUrl, c.items?.length])).toEqual([[C1, `${BUILDER}/v1/storage/preview/g1/contents/`, 1]])
    expect(sent.at(-1)).toEqual({ kind: 'selfPreview', active: true, failures: [{ collectionId: C2, reason: 'no-access' }] })
    expect(http.signedBody).toHaveBeenCalledTimes(3)
  })

  it("reports an unknown collection, and reads files unsigned from Decentraland's builder without grants", async () => {
    const { builder } = await load(NONE)
    host.builder = 'https://builder-api.decentraland.org'
    builderAnswers({
      [`/v1/collections/${C1}/items`]: err(404),
      [`/v1/collections/${C2}/items`]: listing(wearable(ITEM_A, 'Hat')),
      [`/v1/collections/${C2}/preview-grant`]: err(405)
    })
    await builder.loadBuilderCollections([C1, C2])
    expect(builder.builderFailures()).toEqual([{ collectionId: C1, reason: 'not-found' }])
    expect(registered[0]).toMatchObject({ collectionId: C2, baseUrl: 'https://builder-api.decentraland.org/v1/storage/contents/', expiresAt: null })

    http.signedBody.mockClear()
    await builder.keepReadable('tick', undefined, Date.now() + 60 * 60 * 1000)
    await builder.keepReadable('denied', C2)
    expect(http.signedBody).not.toHaveBeenCalled()
  })

  it('reports a collection on a builder without a grant route as unavailable', async () => {
    const { builder } = await load(NONE)
    builderAnswers({ [`/v1/collections/${C1}/items`]: listing(wearable(ITEM_A, 'Hat')), [`/v1/collections/${C1}/preview-grant`]: err(404) })
    await builder.loadBuilderCollections([C1])
    expect(builder.builderFailures()).toEqual([{ collectionId: C1, reason: 'unavailable' }])
    expect(registered).toEqual([])
  })

  it('reloads for a new account and drops a load the old account started', async () => {
    const { builder } = await load(NONE)
    let release: () => void = () => {}
    const held = new Promise<void>((resolve) => {
      release = resolve
    })
    http.signedBody.mockImplementation(async (url: string) => {
      const path = url.replace(host.builder, '')
      if (path === `/v1/collections/${C1}/items`) {
        await held
        return listing(wearable(ITEM_A, 'Old'))
      }
      if (path === `/v1/collections/${C2}/items`) return listing(wearable(ITEM_B, 'New'))
      if (path.endsWith('/preview-grant')) return grant('g1')
      throw new http.HttpError(500, '')
    })
    const stale = builder.loadBuilderCollections([C1])
    for (const listener of account.listeners) listener()
    await builder.loadBuilderCollections([C2])
    release()
    await stale
    expect((await builder.builderDrafts([C2], 'wearable')).map((d) => d.name)).toEqual(['New'])
    expect(registered.map((c) => c.collectionId)).toEqual([C2])
  })

  it('reports a collection whose grant is refused', async () => {
    const { builder } = await load(NONE)
    builderAnswers({ [`/v1/collections/${C1}/items`]: listing(), [`/v1/collections/${C1}/preview-grant`]: err(403) })
    await builder.loadBuilderCollections([C1])
    expect(builder.builderFailures()).toEqual([{ collectionId: C1, reason: 'no-access' }])
    expect(registered).toEqual([])
  })

  it('sends nothing to the builder outside a builder session', async () => {
    const { selfPreview } = await load({ ...NONE, wearables: ['urn:a'] })
    const { ask } = ctxFor(selfPreview.registerSelfPreview)
    await ask('hello')
    expect(http.signedBody).not.toHaveBeenCalled()
    expect(registered).toEqual([])
  })
})

describe('keeping grants readable', () => {
  async function loaded() {
    const { builder } = await load(NONE)
    builderAnswers({
      [`/v1/collections/${C1}/items`]: listing(wearable(ITEM_A, 'Hat')),
      [`/v1/collections/${C1}/preview-grant`]: [grant('g1'), grant('g2'), grant('g3')]
    })
    await builder.loadBuilderCollections([C1])
    registered.length = 0
    return builder
  }

  it('moves the files to a new grant before the old one expires', async () => {
    const builder = await loaded()
    await builder.keepReadable('tick', undefined, Date.now())
    expect(registered).toEqual([])
    await builder.keepReadable('tick', undefined, Date.parse(IN_TEN_MINUTES) - 60 * 1000)
    expect(registered).toEqual([{ collectionId: C1, baseUrl: `${BUILDER}/v1/storage/preview/g2/contents/`, expiresAt: Date.parse(IN_TEN_MINUTES), items: null }])
    const drafts = await builder.builderDrafts([C1], 'wearable')
    expect(drafts[0].def.thumbnailUrl).toBe(`${BUILDER}/v1/storage/preview/g2/contents/bafythumb`)
  })

  it('registers the items again after a refused read or a missed expiry', async () => {
    const builder = await loaded()
    await builder.keepReadable('denied', C1)
    expect(registered[0]).toMatchObject({ baseUrl: `${BUILDER}/v1/storage/preview/g2/contents/` })
    expect(registered[0].items).toHaveLength(1)
    await builder.keepReadable('tick', undefined, Date.parse(IN_TEN_MINUTES) + 1)
    expect(registered[1].items).toHaveLength(1)
  })

  it('registers again on a denied event from the engine', async () => {
    const { selfPreview } = await load({ ...NONE, builderCollections: [C1] })
    builderAnswers({
      [`/v1/collections/${C1}/items`]: listing(wearable(ITEM_A, 'Hat')),
      [`/v1/collections/${C1}/preview-grant`]: [grant('g1'), grant('g2')]
    })
    api.BevyApi.getSelfPreviewEventStream = async () => ({ async *[Symbol.asyncIterator]() {} })
    const { ask } = ctxFor(selfPreview.registerSelfPreview)
    await ask('hello')
    registered.length = 0
    await streams.onItem?.({ kind: 'denied', collectionId: C1 } satisfies SelfPreviewEvent)
    expect(registered[0].items).toHaveLength(1)
  })

  it('renews a grant near its expiry on the 30 second tick, not before', async () => {
    const { selfPreview } = await load({ ...NONE, builderCollections: [C1] })
    const inAMinute = new Date(Date.now() + 60 * 1000).toISOString()
    builderAnswers({
      [`/v1/collections/${C1}/items`]: listing(wearable(ITEM_A, 'Hat')),
      [`/v1/collections/${C1}/preview-grant`]: [grant('g1', inAMinute), grant('g2')]
    })
    const { ask, systems } = ctxFor(selfPreview.registerSelfPreview)
    await ask('hello')
    registered.length = 0
    const tick = (dt: number) => {
      for (const system of systems) system(dt)
    }
    tick(29)
    await Promise.resolve()
    expect(registered).toEqual([])
    tick(1)
    await vi.waitFor(() => {
      expect(registered).toEqual([expect.objectContaining({ collectionId: C1, baseUrl: `${BUILDER}/v1/storage/preview/g2/contents/`, items: null })])
    })
  })

  it('sends the shown grid page and emotes again with the renewed thumbnails', async () => {
    const { selfPreview, catalog, emotes, builder } = await load({ ...NONE, builderCollections: [C1] })
    builderAnswers({
      [`/v1/collections/${C1}/items`]: listing(wearable(ITEM_A, 'Hat'), emote(ITEM_E)),
      [`/v1/collections/${C1}/preview-grant`]: [grant('g1'), grant('g2')]
    })
    http.getJson.mockResolvedValue({ elements: [], totalAmount: 0 })
    const page = ctxFor((ctx) => {
      selfPreview.registerSelfPreview(ctx)
      catalog.registerCatalog(ctx)
      emotes.registerEmotes(ctx)
    })
    await page.ask('hello')
    await page.ask('catalogQuery', { catalog: 'wearables', page: 0, pageSize: 10, requestId: 7 })
    await page.ask('getEmotes')
    await builder.keepReadable('renew', C1)
    const fresh = `${BUILDER}/v1/storage/preview/g2/contents/bafythumb`
    await vi.waitFor(() => {
      const pages = page.sent.filter((m) => m.kind === 'catalogPage')
      expect(pages).toHaveLength(2)
      expect(pages[1]).toMatchObject({ requestId: 7, items: [expect.objectContaining({ thumbnail: fresh })] })
      const lists = page.sent.filter((m) => m.kind === 'emotes')
      expect(lists).toHaveLength(2)
      expect(lists[1].kind === 'emotes' && lists[1].emotes.at(-1)?.thumbnail).toBe(fresh)
    })
  })

  it('reports a collection whose renewal fails', async () => {
    const { selfPreview, builder } = await load({ ...NONE, builderCollections: [C1] })
    builderAnswers({
      [`/v1/collections/${C1}/items`]: listing(wearable(ITEM_A, 'Hat')),
      [`/v1/collections/${C1}/preview-grant`]: [grant('g1'), err(503)]
    })
    const { ask, sent } = ctxFor(selfPreview.registerSelfPreview)
    await ask('hello')
    await builder.keepReadable('renew', C1)
    await vi.waitFor(() => {
      expect(sent.at(-1)).toEqual({ kind: 'selfPreview', active: true, failures: [{ collectionId: C1, reason: 'unavailable' }] })
    })
    expect(await builder.builderDrafts([C1], 'wearable')).toEqual([])
  })
})

describe('the Backpack in a builder session', () => {
  const owned = (urn: string, category = 'hat') => ({ urn, name: urn, rarity: 'rare', category })

  it('lists drafts first, then every owned page, one entry per urn, paged here', async () => {
    const { wearables } = await load({ ...NONE, builderCollections: [C1, C2] })
    const draftUrn = `urn:decentraland:off-chain:builder-preview:${ITEM_A}`
    builderAnswers({
      [`/v1/collections/${C1}/items`]: listing(wearable(ITEM_A, 'Hat'), emote(ITEM_E)),
      [`/v1/collections/${C1}/preview-grant`]: grant('g1'),
      [`/v1/collections/${C2}/items`]: listing(wearable(ITEM_B, 'Shirt', 'upper_body')),
      [`/v1/collections/${C2}/preview-grant`]: grant('g2')
    })
    http.getJson.mockResolvedValueOnce({ elements: [owned('urn:o1'), owned(draftUrn), owned('urn:o2')], totalAmount: 3 })
    const first = await wearables.fetchWearablesPage('0xme', { page: 0, pageSize: 3 })
    expect(first.items.map((w) => w.urn)).toEqual([draftUrn, `urn:decentraland:off-chain:builder-preview:${ITEM_B}`, 'urn:o1'])
    expect([first.total, first.failed]).toEqual([4, false])
    expect(first.items[0]).toMatchObject({ name: 'Hat', category: 'hat', thumbnail: `${BUILDER}/v1/storage/preview/g1/contents/bafythumb` })
    expect(http.getJson.mock.calls[0][0]).toContain('/explorer/0xme/wearables?pageNum=1&pageSize=200')

    const second = await wearables.fetchWearablesPage('0xme', { page: 1, pageSize: 3 })
    expect(second.items.map((w) => w.urn)).toEqual(['urn:o2'])
    expect(http.getJson).toHaveBeenCalledTimes(1)

    http.getJson.mockResolvedValueOnce({ elements: [owned('urn:o1')], totalAmount: 1 })
    const hats = await wearables.fetchWearablesPage('0xme', { page: 0, pageSize: 10, category: 'hat' })
    expect(hats.items.map((w) => w.urn)).toEqual([draftUrn, 'urn:o1'])
  })

  it('shows the drafts when the owned catalog fails, and fails only with nothing to show', async () => {
    const { wearables } = await load({ ...NONE, builderCollections: [C1] })
    builderAnswers({ [`/v1/collections/${C1}/items`]: listing(wearable(ITEM_A, 'Hat')), [`/v1/collections/${C1}/preview-grant`]: grant('g1') })
    http.getJson.mockRejectedValue(new Error('catalyst down'))
    const withDrafts = await wearables.fetchWearablesPage('0xme', { page: 0, pageSize: 10 })
    expect([withDrafts.items.length, withDrafts.failed]).toEqual([1, false])
    const none = await wearables.fetchWearablesPage('0xme', { page: 0, pageSize: 10, category: 'feet' })
    expect(none).toEqual({ items: [], total: 0, failed: true })
  })

  it('keeps the randomizer on the owned and base catalogs, and drops base drafts for collectibles only', async () => {
    const { wearables } = await load({ ...NONE, builderCollections: [C1] })
    builderAnswers({
      [`/v1/collections/${C1}/items`]: listing(wearable(ITEM_A, 'Hat'), { ...wearable(ITEM_B, 'Rare Hat'), rarity: 'epic' }),
      [`/v1/collections/${C1}/preview-grant`]: grant('g1')
    })
    http.getJson.mockResolvedValue({ elements: [owned('urn:o1')], totalAmount: 1 })
    const randomizer = await wearables.fetchWearablesPage('0xme', { page: 0, pageSize: 10, collectionTypes: ['base-wearable'] })
    expect(randomizer.items.map((w) => w.urn)).toEqual(['urn:o1'])
    expect(http.signedBody).not.toHaveBeenCalled()
    const collectibles = await wearables.fetchWearablesPage('0xme', { page: 0, pageSize: 10, collectiblesOnly: true })
    expect(collectibles.items.map((w) => w.urn)).toEqual([`urn:decentraland:off-chain:builder-preview:${ITEM_B}`, 'urn:o1'])
  })

  it('lists the drafts before a launch URN list, in place of the owned catalog', async () => {
    const { wearables } = await load({ ...NONE, builderCollections: [C1], wearables: ['urn:decentraland:matic:collections-v2:0xabc:0'] })
    builderAnswers({ [`/v1/collections/${C1}/items`]: listing(wearable(ITEM_A, 'Hat')), [`/v1/collections/${C1}/preview-grant`]: grant('g1') })
    http.getJson.mockResolvedValue({ wearables: [{ id: 'urn:decentraland:matic:collections-v2:0xabc:0', name: 'Chain Hat', rarity: 'rare', data: { category: 'hat' } }] })
    const page = await wearables.fetchWearablesPage('0xme', { page: 0, pageSize: 10 })
    expect(page.items.map((w) => w.urn)).toEqual([`urn:decentraland:off-chain:builder-preview:${ITEM_A}`, 'urn:decentraland:matic:collections-v2:0xabc:0'])
    expect(http.getJson.mock.calls.some(([url]) => url.includes('/explorer/0xme/wearables'))).toBe(false)
  })

  it('resolves an equipped draft from memory', async () => {
    const { wearables, builder } = await load(NONE)
    builderAnswers({ [`/v1/collections/${C1}/items`]: listing(wearable(ITEM_A, 'Hat')), [`/v1/collections/${C1}/preview-grant`]: grant('g1') })
    await builder.loadBuilderCollections([C1])
    const [resolved] = await wearables.resolveWearables([`urn:decentraland:off-chain:builder-preview:${ITEM_A}`])
    expect(resolved).toMatchObject({ name: 'Hat', category: 'hat', thumbnail: `${BUILDER}/v1/storage/preview/g1/contents/bafythumb` })
    expect(http.getJson).not.toHaveBeenCalled()
  })

  it('lists the base emotes and the drafts, with no owned catalog read', async () => {
    const { emotes } = await load({ ...NONE, builderCollections: [C1] })
    builderAnswers({ [`/v1/collections/${C1}/items`]: listing(wearable(ITEM_A, 'Hat'), emote(ITEM_E)), [`/v1/collections/${C1}/preview-grant`]: grant('g1') })
    const { sent, ask } = ctxFor(emotes.registerEmotes)
    await ask('getEmotes')
    expect(http.getJson).not.toHaveBeenCalled()
    const message = sent.find((m) => m.kind === 'emotes')
    const list = message?.kind === 'emotes' ? message.emotes : []
    expect(list.at(-1)).toMatchObject({ urn: `urn:decentraland:off-chain:builder-preview:${ITEM_E}`, name: 'Wave Draft', rarity: 'rare' })
    expect(list.slice(0, -1).every((e) => e.rarity === 'base')).toBe(true)
  })
})
