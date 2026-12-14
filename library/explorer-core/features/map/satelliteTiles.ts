// Both HUD maps draw available detail over the base atlas. A tile is published only after the
// browser decodes its versioned JPEG, so its nearest loaded ancestor can cover it while loading.

import { classicSatelliteMap, serviceUrl } from '@hud-host'
import {
  DETAIL_BASE_LEVEL,
  parseSatelliteManifest,
  planDetail,
  satelliteTilePath,
  tileKey,
  tileParent,
  tileRect,
  type ParcelRect,
  type SatelliteManifest,
  type TileId
} from './atlas'

export interface DetailView {
  rect: ParcelRect
  /** Device px per parcel on screen. */
  pxPerParcel: number
}

export interface DetailTile {
  key: string
  level: number
  url: string
  rect: ParcelRect
}

type ClassicTileReader = (path: string) => Promise<string | null>

interface SatelliteDetailOptions {
  base: string
  /** The classic source needs its engine reader. A host without one keeps the base chunks. */
  classicReader?: ClassicTileReader | null
  decodeTile?: (url: string) => Promise<void>
  loadManifest?: (url: string) => Promise<SatelliteManifest | null>
  capacity?: number
}

const MAX_IN_FLIGHT = 4
const CAPACITY = 128
const RETRY_MS = 30_000
const MAX_RETRY_MS = 5 * 60_000
// The deployment advertises a one-minute cache lifetime for the unversioned manifest.
const MANIFEST_REFRESH_MS = 60_000

async function decodeTile(url: string): Promise<void> {
  const img = new Image()
  img.src = url
  await img.decode()
}

async function loadManifest(url: string): Promise<SatelliteManifest | null> {
  const response = await fetch(url, { signal: AbortSignal.timeout(15_000) })
  if (!response.ok) {
    await response.body?.cancel()
    if (response.status === 404) return null
    throw new Error(`satellite map manifest ${response.status}`)
  }
  const manifest = parseSatelliteManifest(await response.json())
  if (manifest == null) throw new Error('invalid satellite map manifest')
  return manifest
}

// The minimap and full map can open at different times on the same deployment.
const manifestReads = new Map<string, { until: number; read: Promise<SatelliteManifest | null> }>()

function sharedManifest(url: string): Promise<SatelliteManifest | null> {
  const cached = manifestReads.get(url)
  if (cached && Date.now() < cached.until) return cached.read
  const read = loadManifest(url)
  const entry = { until: Infinity, read }
  manifestReads.set(url, entry)
  void read.then((manifest) => {
    if (manifest == null) manifestReads.delete(url)
    else entry.until = Date.now() + MANIFEST_REFRESH_MS
  }, () => manifestReads.delete(url))
  return read
}

interface Loaded {
  tile: TileId
  url: string
  src: string
}

/** Choose once from the selected deployment. A missing JPEG never triggers a request to another tile service. */
export function satelliteDetailForHost(reader?: ClassicTileReader): SatelliteDetail {
  return classicSatelliteMap
    ? new SatelliteDetail({ base: `${serviceUrl('abgenCdn')}/SatelliteMaps`, classicReader: reader ?? null, loadManifest: sharedManifest })
    : new SatelliteDetail({ base: serviceUrl('satelliteMaps'), loadManifest: sharedManifest })
}

function jpegObjectUrl(base64: string): string {
  const binary = atob(base64)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < bytes.length; i++) bytes[i] = binary.charCodeAt(i)
  return URL.createObjectURL(new Blob([bytes], { type: 'image/jpeg' }))
}

export class SatelliteDetail {
  private readonly base: string
  private readonly classicReader: ClassicTileReader | null | undefined
  private readonly decode: (url: string) => Promise<void>
  private readonly readManifest: (url: string) => Promise<SatelliteManifest | null>
  private readonly capacity: number
  private manifest: SatelliteManifest | null = null
  private manifestLoading = false
  private nextManifestAt = 0
  private manifestRetryMs = RETRY_MS
  /** One decoded capture per coordinate, least recently drawn first. */
  private readonly cache = new Map<string, Loaded>()
  /** Immutable URLs distinguish overlapping requests for different captures of one tile. */
  private readonly inFlight = new Set<string>()
  private readonly retries = new Map<string, { at: number; delay: number }>()
  private wanted: TileId[] = []
  private snapshot: readonly DetailTile[] = []
  private timer: ReturnType<typeof setTimeout> | null = null
  private readonly listeners = new Set<() => void>()

  constructor(options: SatelliteDetailOptions) {
    this.base = options.base
    this.classicReader = options.classicReader
    this.decode = options.decodeTile ?? decodeTile
    this.readManifest = options.loadManifest ?? loadManifest
    this.capacity = options.capacity ?? CAPACITY
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => { this.listeners.delete(listener) }
  }

  getSnapshot = (): readonly DetailTile[] => this.snapshot

  private readonly visibilityChanged = () => this.refresh()

  /** A hidden or unmounted view stops manifest polling and tile retries. */
  setView(view: DetailView | null): void {
    const active = this.wanted.length > 0
    this.wanted = view == null || this.classicReader === null ? [] : this.plan(view)
    if (typeof document !== 'undefined' && active !== (this.wanted.length > 0)) {
      if (active) document.removeEventListener('visibilitychange', this.visibilityChanged)
      else document.addEventListener('visibilitychange', this.visibilityChanged)
    }
    if (view == null) {
      for (const tile of this.cache.values()) this.release(tile.src)
      this.cache.clear()
    }
    this.refresh()
  }

  /** Request the tiles nearest the centre first. */
  private plan(view: DetailView): TileId[] {
    const { tiles } = planDetail(view.rect, view.pxPerParcel)
    const cx = (view.rect.xMin + view.rect.xMax) / 2
    const cy = (view.rect.yMin + view.rect.yMax) / 2
    const distance = (t: TileId): number => {
      const r = tileRect(t)
      return Math.hypot((r.xMin + r.xMax) / 2 - cx, (r.yMin + r.yMax) / 2 - cy)
    }
    return tiles.map((t) => ({ t, d: distance(t) })).sort((a, b) => a.d - b.d).map(({ t }) => t)
  }

  private url(tile: TileId): string | null {
    const path = this.manifest && satelliteTilePath(this.manifest, tile, this.classicReader ? 'ktx2' : 'jpg')
    return path == null ? null : `${this.base}/${path}`
  }

  private refresh(): void {
    if (this.timer !== null) clearTimeout(this.timer)
    this.timer = null
    if (this.wanted.length && typeof document !== 'undefined' && document.visibilityState === 'hidden') return
    const now = Date.now()
    if (this.retries.size) {
      const wanted = new Set(this.wanted.map((tile) => this.url(tile)))
      for (const url of this.retries.keys()) if (!wanted.has(url)) this.retries.delete(url)
    }
    if (this.wanted.length && !this.manifestLoading && this.nextManifestAt <= now) void this.refreshManifest()
    let wakeAt = this.manifestLoading ? Infinity : this.nextManifestAt
    const visible: TileId[] = []
    for (const tile of this.wanted) {
      const url = this.url(tile)
      if (url == null) continue
      visible.push(tile)
      const retry = this.retries.get(url)
      if (retry && retry.at > now) wakeAt = Math.min(wakeAt, retry.at)
      else if (this.inFlight.size < MAX_IN_FLIGHT && !this.inFlight.has(url) && this.cache.get(tileKey(tile))?.url !== url) {
        void this.load(tile, url)
      }
    }
    this.publish(visible)
    if (this.wanted.length && Number.isFinite(wakeAt)) {
      this.timer = setTimeout(() => this.refresh(), Math.max(0, wakeAt - now))
    }
  }

  private async refreshManifest(): Promise<void> {
    this.manifestLoading = true
    const url = `${this.base}/manifest.json`
    let available = false
    try {
      const manifest = await this.readManifest(url)
      available = manifest != null
      if (manifest != null) this.manifest = manifest
    } catch {
      // Keep drawing the last known capture while a refresh is unavailable.
    } finally {
      const sharedUntil = this.readManifest === sharedManifest ? manifestReads.get(url)?.until : undefined
      const refreshAt = this.classicReader ? Infinity : sharedUntil ?? Date.now() + MANIFEST_REFRESH_MS
      this.nextManifestAt = available ? refreshAt : Date.now() + this.manifestRetryMs
      this.manifestRetryMs = available ? RETRY_MS : Math.min(MAX_RETRY_MS, this.manifestRetryMs * 2)
      this.manifestLoading = false
      this.refresh()
    }
  }

  private async load(tile: TileId, url: string): Promise<void> {
    this.inFlight.add(url)
    let src = url
    try {
      if (this.classicReader) {
        const bytes = await this.classicReader(url.slice(this.base.length + 1))
        if (bytes == null) throw new Error('satellite tile unavailable')
        src = jpegObjectUrl(bytes)
      }
      await this.decode(src)
      this.retries.delete(url)
      if (this.wanted.length && this.url(tile) === url) {
        const key = tileKey(tile)
        const previous = this.cache.get(key)
        this.cache.set(key, { tile, url, src })
        if (previous) this.release(previous.src)
        src = '' // The cache owns the image now.
        this.evict()
      }
    } catch {
      if (this.url(tile) === url) {
        const previous = this.retries.get(url)
        const delay = previous ? Math.min(MAX_RETRY_MS, previous.delay * 2) : RETRY_MS
        this.retries.set(url, { at: Date.now() + delay, delay })
      }
    } finally {
      this.release(src)
      this.inFlight.delete(url)
      this.refresh()
    }
  }

  private release(src: string): void {
    if (src.startsWith('blob:')) URL.revokeObjectURL(src)
  }

  private evict(): void {
    if (this.cache.size <= this.capacity) return
    const keep = new Set(this.wanted.map(tileKey))
    for (const [key, tile] of this.cache) {
      if (this.cache.size <= this.capacity) break
      if (keep.has(key)) continue
      this.cache.delete(key)
      this.release(tile.src)
    }
  }

  /** A previous capture or coarser tile stays visible while its replacement loads. */
  private publish(visible: readonly TileId[]): void {
    const chosen = new Map<string, Loaded>()
    for (const tile of visible) {
      for (let t = tile; t.level >= DETAIL_BASE_LEVEL; t = tileParent(t)) {
        const key = tileKey(t)
        const hit = this.cache.get(key)
        if (hit != null) {
          chosen.set(key, hit)
          break
        }
      }
    }
    const list = [...chosen.entries()].sort(([, a], [, b]) => a.tile.level - b.tile.level)
    for (const [key, loaded] of list) {
      this.cache.delete(key)
      this.cache.set(key, loaded)
    }
    if (this.snapshot.length === list.length && list.every(([, loaded], i) => loaded.src === this.snapshot[i].url)) return
    this.snapshot = list.map(([key, { tile, src }]) => ({ key, level: tile.level, url: src, rect: tileRect(tile) }))
    for (const listener of this.listeners) listener()
  }
}
