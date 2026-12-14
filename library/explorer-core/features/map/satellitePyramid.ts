// The satellite map's grid and its detail pyramid: which tiles of which level a view needs, where each
// tile lies, its path under the tile source and the manifest of capture versions. Plain functions with no
// host, so a page that is not a HUD host (the web Shop's LAND map) plans the same tiles; atlas.ts
// re-exports them for the HUD.

export const GRID = 8 // 8×8 satellite chunks
export const PARCELS_PER_TILE = 40 // one chunk spans 40 parcels
export const SPAN = GRID * PARCELS_PER_TILE // 320 parcels across
// The top-left chunk's centre is parcel (-133, 132) and chunks are 40 wide, so the grid's top-left
// corner sits at parcel (-153, 152). x increases right, y increases up.
export const ORIGIN_X = -153 // parcel x at the atlas left edge
export const ORIGIN_Y = 152 // parcel y at the atlas top edge

// The base chunks: one pre-baked jpg (512 px) per chunk of the 8×8 grid, the same source and geometry
// unity-explorer's SatelliteChunkController uses. A map draws them under the detail pyramid at every zoom.
export const TILE_BASE_URL = 'https://media.githubusercontent.com/media/genesis-city/parcels/new-client-images/maps/lod-0/3/'

/** File {col}%2C{row}.jpg is the chunk at column `col` (left→right), row `row` (top→bottom). */
export function tileUrl(col: number, row: number): string {
  return `${TILE_BASE_URL}${col}%2C${row}.jpg`
}

// ---- satellite detail pyramid ----------------------------------------------

// Over the base chunks the same 8×8 grid has a pyramid of satellite tiles: level L splits it into
// 2^L × 2^L tiles, `i` counting east and `j` south from the atlas's top-left corner. Level 3 covers
// one base chunk with a newer capture than the chunk's own image; level 8 is 1.25 parcels per tile. The tiles are
// listed per section (one section per base chunk) in a
// manifest. Rects here are in parcel space — the atlas's own axes, x east and y north — and a
// parcel-space unit is exactly one map unit divided by atlas.ts's `PARCEL_UNITS`.

export const DETAIL_BASE_LEVEL = 3
export const DETAIL_MAX_LEVEL = 8
export const DETAIL_TILE_PX = 1024
/** Screen px per parcel at which a level-3 tile shows one image px per screen px. */
export const BASE_PX_PER_PARCEL = DETAIL_TILE_PX / PARCELS_PER_TILE
/** The most tiles a view may ask for; a finer level than this allows is stepped down from. */
export const MAX_DETAIL_TILES = 64
/** The most level-3 tiles a view may ask for, nearest its centre; the base chunks cover the rest. */
export const MAX_BASE_LEVEL_TILES = 16

export interface ParcelRect {
  xMin: number
  yMin: number
  xMax: number
  yMax: number
}

export interface TileId {
  level: number
  i: number
  j: number
}

export interface TileRange {
  level: number
  i0: number
  i1: number
  j0: number
  j1: number
}

/** The pyramid level whose tiles best match `screenPxPerParcel` device px per parcel, biased 0.4
 *  of a level toward sharper imagery. */
export function levelFor(screenPxPerParcel: number): number {
  if (!(screenPxPerParcel > 0)) return DETAIL_BASE_LEVEL
  const level = DETAIL_BASE_LEVEL + Math.round(Math.log2(screenPxPerParcel / BASE_PX_PER_PARCEL) + 0.4)
  return Math.min(DETAIL_MAX_LEVEL, Math.max(DETAIL_BASE_LEVEL, level))
}

/** Tiles along one side of the grid at `level`. */
export const tilesPerSide = (level: number): number => 2 ** level

/** Parcels along one tile's side at `level`. */
export const tileParcels = (level: number): number => SPAN / tilesPerSide(level)

/** Indices lo..hi of the tiles of side `size` that overlap [min, max] measured from the grid edge,
 *  clamped to `count` tiles; null when the span lies wholly outside the grid. */
function axisRange(min: number, max: number, size: number, count: number): [number, number] | null {
  const lo = Math.floor(min / size)
  const hi = Math.max(lo, Math.ceil(max / size) - 1)
  if (hi < 0 || lo > count - 1) return null
  return [Math.max(0, lo), Math.min(count - 1, hi)]
}

/** The tiles of `level` overlapping a parcel-space rect, clamped to the grid; null when the rect
 *  lies outside it. */
export function tileRange(rect: ParcelRect, level: number): TileRange | null {
  const size = tileParcels(level)
  const count = tilesPerSide(level)
  const cols = axisRange(rect.xMin - ORIGIN_X, rect.xMax - ORIGIN_X, size, count)
  const rows = axisRange(ORIGIN_Y - rect.yMax, ORIGIN_Y - rect.yMin, size, count)
  if (cols == null || rows == null) return null
  return { level, i0: cols[0], i1: cols[1], j0: rows[0], j1: rows[1] }
}

const rangeCount = (r: TileRange): number => (r.i1 - r.i0 + 1) * (r.j1 - r.j0 + 1)

/**
 * The detail tiles a view needs: the level `levelFor` picks, stepped down until the rect covers at
 * most `MAX_DETAIL_TILES`. Level 3 is a newer capture of the base chunks, so it is drawn over them
 * at every zoom, but only the `MAX_BASE_LEVEL_TILES` nearest the rect's centre: a view of the whole
 * city keeps the older chunks at its edges rather than decoding all 64 tiles.
 */
export function planDetail(rect: ParcelRect, screenPxPerParcel: number): { level: number; tiles: TileId[] } {
  let level = levelFor(screenPxPerParcel)
  let range = tileRange(rect, level)
  while (range != null && level > DETAIL_BASE_LEVEL && rangeCount(range) > MAX_DETAIL_TILES) {
    level--
    range = tileRange(rect, level)
  }
  if (range == null) return { level, tiles: [] }
  const tiles: TileId[] = []
  for (let j = range.j0; j <= range.j1; j++) {
    for (let i = range.i0; i <= range.i1; i++) tiles.push({ level, i, j })
  }
  if (level > DETAIL_BASE_LEVEL || tiles.length <= MAX_BASE_LEVEL_TILES) return { level, tiles }
  const cx = (rect.xMin + rect.xMax) / 2
  const cy = (rect.yMin + rect.yMax) / 2
  const distance = (t: TileId): number => {
    const r = tileRect(t)
    return Math.hypot((r.xMin + r.xMax) / 2 - cx, (r.yMin + r.yMax) / 2 - cy)
  }
  const nearest = tiles.map((t) => ({ t, d: distance(t) })).sort((a, b) => a.d - b.d)
  return { level, tiles: nearest.slice(0, MAX_BASE_LEVEL_TILES).map(({ t }) => t) }
}

/** A tile's parcel-space rect. */
export function tileRect(tile: TileId): ParcelRect {
  const size = tileParcels(tile.level)
  const xMin = ORIGIN_X + tile.i * size
  const yMax = ORIGIN_Y - tile.j * size
  return { xMin, yMin: yMax - size, xMax: xMin + size, yMax }
}

/** The tile one level up that contains `tile`. */
export const tileParent = (tile: TileId): TileId => ({ level: tile.level - 1, i: tile.i >> 1, j: tile.j >> 1 })

export const tileKey = (tile: TileId): string => `${tile.level}/${tile.i},${tile.j}`

/** The manifest section (the base chunk's column and row) a tile belongs to. */
export function tileSection(tile: TileId): { sx: number; sy: number } {
  const shift = tile.level - DETAIL_BASE_LEVEL
  return { sx: tile.i >> shift, sy: tile.j >> shift }
}

/** A rect grown by `share` of its own size on every side. */
export function growRect(rect: ParcelRect, share: number): ParcelRect {
  const dx = (rect.xMax - rect.xMin) * share
  const dy = (rect.yMax - rect.yMin) * share
  return { xMin: rect.xMin - dx, yMin: rect.yMin - dy, xMax: rect.xMax + dx, yMax: rect.yMax + dy }
}

export function rectContains(outer: ParcelRect, inner: ParcelRect): boolean {
  return inner.xMin >= outer.xMin && inner.yMin >= outer.yMin && inner.xMax <= outer.xMax && inner.yMax <= outer.yMax
}

/** The detail tile versions, by section (`"sx,sy"`). A section it lacks has no tiles. */
export type SatelliteManifest = ReadonlyMap<string, string>

/** The manifest's `sections` as a map, or null when the document is not one. */
export function parseSatelliteManifest(json: unknown): SatelliteManifest | null {
  if (typeof json !== 'object' || json === null) return null
  const sections = (json as { sections?: unknown }).sections
  // an object of sections; an array is no manifest (its indices are not section keys)
  if (typeof sections !== 'object' || sections === null || Array.isArray(sections)) return null
  const out = new Map<string, string>()
  for (const [key, version] of Object.entries(sections)) {
    if (/^[0-7],[0-7]$/.test(key) && typeof version === 'string' && /^[A-Za-z0-9._-]{1,64}$/.test(version) && !/^\.+$/.test(version)) out.set(key, version)
  }
  return out
}

/** The tile's path under the tile source, or null when its section has no tiles. */
export function satelliteTilePath(manifest: SatelliteManifest, tile: TileId, extension: 'jpg' | 'ktx2' = 'jpg'): string | null {
  const { sx, sy } = tileSection(tile)
  const version = manifest.get(`${sx},${sy}`)
  if (version === undefined) return null
  return `sections/${sx}%2C${sy}/${encodeURIComponent(version)}/${tile.level}/${tile.i}%2C${tile.j}.${extension}`
}
