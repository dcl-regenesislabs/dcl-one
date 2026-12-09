// Builder-collection preview: a self-preview session's unpublished wearables and emotes, listed by
// the builder, registered with the engine under a short-lived read grant, and kept readable.
//   from: builder GET /v1/collections/:id/items and /v1/collections/:id/preview-grant (signed),
//         SystemApi.getSelfPreviewEventStream (a file read that answered 401, a debug renew)
//   to:   SystemApi.setPreviewCollection; ./collections (primed definitions); ./wearables and
//         ./emotes read the drafts; ./selfPreview reports the failures to the page
import { BevyApi } from '../bevy-api'
import { HttpError, serviceBase, signedBody } from '../http'
import { identity } from '../identity'
import { relayStream } from '../relay'
import { primeDefs, type ItemDef } from './collections'
import type { Ctx } from '../bridge'
import type { PreviewItem, PreviewItemKind } from '@explorer-core/engine/generated'
import type { SelfPreviewFailure } from '@explorer-core/engine/protocol'

export const PREVIEW_URN_PREFIX = 'urn:decentraland:off-chain:builder-preview:'

// The engine's bounds: a collection over them is refused whole, so items past them are left out here.
const MAX_ITEMS = 500
const MAX_FILES = 300
const MAX_METADATA = 256 * 1024
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i
const HASH = /^[A-Za-z0-9]{1,128}$/
const AUDIO = /\.(mp3|ogg)$/i

const RENEW_BEFORE_MS = 3 * 60 * 1000
const TICK_SECONDS = 30
const MAX_LISTING_PAGES = 20
const LISTING_PAGE_SIZE = 100

/** A builder item as `/v1/collections/:id/items` lists it; unchecked JSON. */
export type BuilderItem = {
  id?: unknown
  name?: unknown
  description?: unknown
  rarity?: unknown
  type?: unknown
  thumbnail?: unknown
  data?: unknown
  contents?: unknown
}

/** A draft as the Backpack lists it. */
export type Draft = {
  urn: string
  kind: PreviewItemKind
  name: string
  description?: string
  rarity: string
  category: string
  isSmart: boolean
  def: ItemDef
}

type Mapped = { item: PreviewItem; draft: Draft; thumbnailFile?: string; contents: Record<string, string> }

type Loaded = {
  id: string
  prefix: string
  /** Unix ms; null on a builder without grants, which is never renewed. */
  expiresAt: number | null
  items: PreviewItem[]
  mapped: Mapped[]
}

export function previewUrn(itemId: string): string {
  return `${PREVIEW_URN_PREFIX}${itemId.toLowerCase()}`
}

const text = (value: unknown): string | undefined => (typeof value === 'string' ? value : undefined)
const strings = (value: unknown): string[] => (Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : [])
const record = (value: unknown): Record<string, unknown> =>
  value != null && typeof value === 'object' && !Array.isArray(value) ? (value as Record<string, unknown>) : {}

/** Why a collection's listing failed, from its status (0: no answer). */
export function listingFailure(status: number): SelfPreviewFailure['reason'] {
  if (status === 401 || status === 403) return 'no-access'
  if (status === 404) return 'not-found'
  return 'unavailable'
}

/** What a failed mint means: a builder without grants (read files unsigned), or a failure. */
export function mintFailure(status: number): 'no-grants' | SelfPreviewFailure['reason'] {
  if (status === 404 || status === 405) return 'no-grants'
  if (status === 403) return 'no-access'
  return 'unavailable'
}

const statusOf = (e: unknown): number => (e instanceof HttpError ? e.status : 0)

/** An item's metadata in the catalyst's wearable or emote shape, the engine's message for it and
 *  the Backpack's draft; null for an item the engine can't load. */
export function mapItem(raw: BuilderItem, prefix: string): Mapped | null {
  const id = text(raw.id)
  const kind = raw.type === 'wearable' || raw.type === 'emote' ? raw.type : null
  if (id == null || !UUID.test(id) || kind == null) return null
  const contents = Object.fromEntries(
    Object.entries(record(raw.contents)).filter((entry): entry is [string, string] => entry[0] !== '' && typeof entry[1] === 'string')
  )
  const files = Object.entries(contents)
  if (files.length === 0 || files.length > MAX_FILES || files.some(([, hash]) => !HASH.test(hash))) return null
  const data = record(raw.data)
  const reps = Array.isArray(data.representations) ? data.representations.map(record) : []
  if (reps.length === 0) return null

  const urn = previewUrn(id)
  const name = text(raw.name) ?? ''
  const description = text(raw.description)
  const rarity = text(raw.rarity) ?? 'base'
  const thumbnailFile = text(raw.thumbnail)
  const category = text(data.category) ?? 'unknown'
  const common = { id: urn, name, description: description ?? '', thumbnail: thumbnailFile ?? '', rarity, i18n: [{ code: 'en', text: name }] }

  let metadata: object
  let defData: ItemDef['data']
  if (kind === 'wearable') {
    const representations = reps.map((r) => ({
      ...r,
      bodyShapes: strings(r.bodyShapes),
      mainFile: text(r.mainFile) ?? '',
      contents: strings(r.contents),
      overrideHides: strings(r.overrideHides),
      overrideReplaces: strings(r.overrideReplaces)
    }))
    const wearableData = { ...data, category, tags: strings(data.tags), hides: strings(data.hides), replaces: strings(data.replaces), representations }
    metadata = { ...common, data: wearableData }
    defData = wearableData
  } else {
    // Builder emotes keep only one audio file outside the representations; the engine plays the one a
    // representation lists.
    const audio = Object.keys(contents).find((file) => AUDIO.test(file))
    const representations = reps.map((r) => {
      const repContents = strings(r.contents)
      return {
        bodyShapes: strings(r.bodyShapes),
        mainFile: text(r.mainFile) ?? '',
        contents: audio != null && !repContents.some((f) => AUDIO.test(f)) ? [...repContents, audio] : repContents
      }
    })
    metadata = { ...common, emoteDataADR74: { category, representations, tags: strings(data.tags), loop: data.loop === true } }
    defData = { representations }
  }
  const json = JSON.stringify(metadata)
  if (json.length > MAX_METADATA) return null
  const isSmart = files.some(([file]) => file.toLowerCase() === 'scene.json' || file.toLowerCase().endsWith('/scene.json'))
  return {
    item: { kind, id: id.toLowerCase(), metadata: json, contents: files },
    contents,
    thumbnailFile,
    draft: {
      urn,
      kind,
      name,
      description,
      rarity,
      category,
      isSmart,
      def: { id: urn, name, rarity, thumbnail: thumbnailFile, data: { ...defData, category }, thumbnailUrl: thumbnailUrlOf(prefix, contents, thumbnailFile) }
    }
  }
}

function thumbnailUrlOf(prefix: string, contents: Record<string, string>, file: string | undefined): string | undefined {
  const hash = file != null ? contents[file] : undefined
  return hash != null ? `${prefix}${hash}` : undefined
}

async function listItems(builder: string, id: string): Promise<BuilderItem[]> {
  const url = `${builder}/v1/collections/${id}/items`
  type Paged = { results?: BuilderItem[]; pages?: number }
  const first = await signedBody<{ data?: BuilderItem[] | Paged }>(url)
  const data = first?.data
  if (Array.isArray(data)) return data
  if (data == null) return []
  const items = [...(data.results ?? [])]
  const pages = Math.min(data.pages ?? 1, MAX_LISTING_PAGES)
  for (let page = 2; page <= pages; page++) {
    const next = await signedBody<{ data?: Paged }>(`${url}?page=${page}&limit=${LISTING_PAGE_SIZE}`)
    items.push(...(next?.data?.results ?? []))
  }
  return items
}

type Grant = { prefix: string; expiresAt: number | null }

async function mint(builder: string, id: string): Promise<Grant> {
  const answer = await signedBody<{ data?: { grant?: unknown; expiresAt?: unknown } }>(`${builder}/v1/collections/${id}/preview-grant`)
  const grant = text(answer?.data?.grant)
  const expiresAt = Date.parse(text(answer?.data?.expiresAt) ?? '')
  if (grant == null || grant === '' || !Number.isFinite(expiresAt)) throw new HttpError(502, '', 'malformed grant')
  return { prefix: `${builder}/v1/storage/preview/${grant}/contents/`, expiresAt }
}

let loaded: Loaded[] = []
let failures: SelfPreviewFailure[] = []
let loading: Promise<void> | null = null
let generation = 0
let changed: (() => void) | null = null

identity.onChange(() => {
  generation += 1
  loaded = []
  failures = []
  loading = null
  changed?.()
})

function fail(id: string, reason: SelfPreviewFailure['reason']): void {
  loaded = loaded.filter((c) => c.id !== id)
  failures = [...failures.filter((f) => f.collectionId !== id), { collectionId: id, reason }]
}

function prime(collection: Loaded): void {
  for (const m of collection.mapped) m.draft.def.thumbnailUrl = thumbnailUrlOf(collection.prefix, m.contents, m.thumbnailFile)
  primeDefs('wearables', collection.mapped.filter((m) => m.draft.kind === 'wearable').map((m) => m.draft.def))
  primeDefs('emotes', collection.mapped.filter((m) => m.draft.kind === 'emote').map((m) => m.draft.def))
}

async function loadOne(builder: string, id: string): Promise<Loaded | SelfPreviewFailure> {
  let listed: BuilderItem[]
  try {
    listed = await listItems(builder, id)
  } catch (e) {
    return { collectionId: id, reason: listingFailure(statusOf(e)) }
  }
  let grant: Grant
  try {
    grant = await mint(builder, id)
  } catch (e) {
    const outcome = mintFailure(statusOf(e))
    if (outcome !== 'no-grants') return { collectionId: id, reason: outcome }
    grant = { prefix: `${builder}/v1/storage/contents/`, expiresAt: null }
  }
  const mapped = listed.flatMap((raw) => mapItem(raw, grant.prefix) ?? []).slice(0, MAX_ITEMS)
  const left = listed.length - mapped.length
  if (left > 0) console.log(`[builderPreview] ${left} item(s) of a collection can't be previewed`)
  const items = mapped.map((m) => m.item)
  try {
    await BevyApi.setPreviewCollection?.({ collectionId: id, baseUrl: grant.prefix, expiresAt: grant.expiresAt, items })
  } catch (e) {
    console.error('[builderPreview] the engine refused a collection', String(e))
    return { collectionId: id, reason: 'unavailable' }
  }
  return { id, ...grant, items, mapped }
}

/** Loads the session's builder collections once per account, one after another in launch order. */
export async function loadBuilderCollections(ids: string[]): Promise<void> {
  if (ids.length === 0) return
  loading ??= (async () => {
    const started = generation
    if (BevyApi.setPreviewCollection == null) {
      failures = ids.map((collectionId) => ({ collectionId, reason: 'unavailable' }))
      return
    }
    const builder = await serviceBase('builderApi').catch(() => null)
    const next: Loaded[] = []
    const failed: SelfPreviewFailure[] = []
    for (const id of ids) {
      const result = builder == null ? { collectionId: id, reason: 'unavailable' as const } : await loadOne(builder, id)
      if (started !== generation) return
      if ('reason' in result) failed.push(result)
      else {
        prime(result)
        next.push(result)
      }
    }
    loaded = next
    failures = failed
  })()
  await loading
}

/** The collections that could not be loaded, for the page. */
export function builderFailures(): SelfPreviewFailure[] {
  return failures
}

/** The drafts of `kind`, collections in launch order and items in the builder's order. */
export async function builderDrafts(ids: string[], kind: PreviewItemKind): Promise<Draft[]> {
  await loadBuilderCollections(ids)
  return loaded.flatMap((c) => c.mapped.filter((m) => m.draft.kind === kind).map((m) => m.draft))
}

async function rebase(collection: Loaded): Promise<void> {
  const builder = await serviceBase('builderApi')
  const grant = await mint(builder, collection.id)
  await BevyApi.setPreviewCollection?.({ collectionId: collection.id, baseUrl: grant.prefix, expiresAt: grant.expiresAt, items: null })
  Object.assign(collection, grant)
  prime(collection)
}

async function reregister(collection: Loaded): Promise<void> {
  const builder = await serviceBase('builderApi')
  const grant = await mint(builder, collection.id)
  await BevyApi.setPreviewCollection?.({ collectionId: collection.id, baseUrl: grant.prefix, expiresAt: grant.expiresAt, items: collection.items })
  Object.assign(collection, grant)
  prime(collection)
}

/** Keeps each granted collection readable: a new grant before the old one expires, and the items
 *  registered again after an expiry the tick missed (a throttled tab) or a refused read. */
export async function keepReadable(how: 'tick' | 'denied' | 'renew', collectionId?: string, now = Date.now()): Promise<void> {
  const started = generation
  let renewed = false
  // fail() replaces `loaded`, so this walks the list as it was
  for (const collection of loaded) {
    if (collection.expiresAt == null) continue
    if (collectionId != null && collection.id !== collectionId) continue
    const expired = how === 'denied' || (how === 'tick' && now >= collection.expiresAt)
    const due = how === 'renew' || now > collection.expiresAt - RENEW_BEFORE_MS
    if (!expired && !due) continue
    try {
      if (expired) await reregister(collection)
      else await rebase(collection)
      renewed = true
    } catch (e) {
      if (started !== generation) return
      fail(collection.id, statusOf(e) === 403 ? 'no-access' : 'unavailable')
      changed?.()
    }
  }
  // thumbnail URLs carry the grant, so lists already shown are sent again with the new one
  if (renewed && started === generation) for (const listener of renewedListeners) listener()
}

const renewedListeners: Array<() => void> = []

/** Runs `listener` after a renewal moved a collection's files to a new grant. */
export function onRenewed(listener: () => void): void {
  renewedListeners.push(listener)
}

/** `onChange` runs when the failures change after the first load, or the account changes. */
export function registerBuilderPreview(ctx: Ctx, onChange: () => void): void {
  changed = onChange
  let busy = false
  let elapsed = 0
  // The scene has no timers: the stream's reopen backoff counts frames here too.
  const waiters: Array<{ left: number; resolve: () => void }> = []
  ctx.push((dt) => {
    for (let i = waiters.length - 1; i >= 0; i--) {
      waiters[i].left -= dt
      if (waiters[i].left <= 0) waiters.splice(i, 1)[0].resolve()
    }
    elapsed += dt
    if (elapsed < TICK_SECONDS || busy || loaded.length === 0) return
    elapsed = 0
    busy = true
    void keepReadable('tick').finally(() => {
      busy = false
    })
  })
  if (BevyApi.getSelfPreviewEventStream != null) {
    const open = BevyApi.getSelfPreviewEventStream
    relayStream(
      'selfPreviewEvents',
      async () => await open(),
      async (event) => {
        await keepReadable(event.kind, event.collectionId)
      },
      async (ms) => await new Promise<void>((resolve) => waiters.push({ left: ms / 1000, resolve }))
    )
  }
}
