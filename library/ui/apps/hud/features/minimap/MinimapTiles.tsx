// The minimap's DOM map layer: the imagery for the `satellite` and `parcel` styles, laid out
// in atlas px (see ../map/atlas.ts) at a fixed base scale.
//
// Nothing here reacts to the player moving or the zoom changing — the parent applies both as
// CSS transforms, so this only re-renders when the *set* of tiles changes (crossing a chunk
// boundary), which is every 40 parcels for satellite and every 16 for parcel, or when a newer
// satellite tile arrives.

import { useEffect, useMemo, useSyncExternalStore } from 'react'
import { ORIGIN_X, ORIGIN_Y, PARCELS_PER_TILE, PARCEL_METERS, atlasPx, tileUrl, type Chunk, type ParcelRect, type ParcelTile } from '@explorer-core/features/map/atlas'
import { SatelliteDetail, type DetailTile } from '@explorer-core/features/map/satelliteTiles'
import styles from './Minimap.module.css'

const NO_TILES: readonly DetailTile[] = []
const noTiles = (): readonly DetailTile[] => NO_TILES
const noSubscribe = (): (() => void) => () => {}

/** The parcel-space rect the chunks cover together, or null when there are none. */
function chunksRect(chunks: readonly Chunk[]): ParcelRect | null {
  if (chunks.length === 0) return null
  const cols = chunks.map((c) => c.col)
  const rows = chunks.map((c) => c.row)
  return {
    xMin: ORIGIN_X + Math.min(...cols) * PARCELS_PER_TILE,
    xMax: ORIGIN_X + (Math.max(...cols) + 1) * PARCELS_PER_TILE,
    yMin: ORIGIN_Y - (Math.max(...rows) + 1) * PARCELS_PER_TILE,
    yMax: ORIGIN_Y - Math.min(...rows) * PARCELS_PER_TILE
  }
}

/**
 * Px per parcel the layer is laid out at. Chosen so the widest zoom only ever downscales and
 * the closest zoom barely upscales — matching the effective max resolution MapPage reaches at
 * full zoom, so both surfaces ask the tile source for the same level of detail.
 */
export const BASE_PX_PER_PARCEL = 32

/**
 * The base chunks, each covered once loaded by the satellite pyramid's level-3 tile of the same
 * rect: a newer capture, decoded by the engine (`fetchTile`). Without a decoder the chunks stay.
 */
export function SatelliteTiles({ chunks, fetchTile }: { chunks: Chunk[]; fetchTile?: (path: string) => Promise<string | null> }): React.JSX.Element {
  const tilePx = PARCELS_PER_TILE * BASE_PX_PER_PARCEL
  const half_a_parcel = BASE_PX_PER_PARCEL / 2
  const store = useMemo(() => (fetchTile == null ? null : new SatelliteDetail({ fetchTile })), [fetchTile])
  useEffect(() => () => store?.dispose(), [store])
  const rect = useMemo(() => chunksRect(chunks), [chunks])
  // no px per parcel: the store plans level 3, one tile per chunk
  useEffect(() => store?.setView(rect == null ? null : { rect, pxPerParcel: 0 }), [store, rect])
  const newer = useSyncExternalStore(store?.subscribe ?? noSubscribe, store?.getSnapshot ?? noTiles)
  const place = (col: number, row: number): React.CSSProperties => ({ left: col * tilePx + half_a_parcel, top: row * tilePx - half_a_parcel })
  return (
    <>
      {chunks.map(({ col, row }) => (
        <img
          key={`${col},${row}`}
          className={styles.tile}
          src={tileUrl(col, row)}
          alt=""
          draggable={false}
          width={tilePx}
          height={tilePx}
          style={place(col, row)}
        />
      ))}
      {newer.map((t) => (
        <img
          key={t.key}
          className={styles.tile}
          src={t.url}
          alt=""
          draggable={false}
          width={tilePx}
          height={tilePx}
          style={place((t.rect.xMin - ORIGIN_X) / PARCELS_PER_TILE, (ORIGIN_Y - t.rect.yMax) / PARCELS_PER_TILE)}
        />
      ))}
    </>
  )
}

export function ParcelTiles({ tile }: { tile: ParcelTile }): React.JSX.Element {
  // The image spans `meters` square around its centre. Its top-left is the corner at minimum
  // x and *maximum* z, because atlas y grows downward while world z grows upward.
  const half = tile.meters / 2
  const topLeft = atlasPx(tile.centerX - half, tile.centerZ + half, BASE_PX_PER_PARCEL)
  const px = (tile.meters / PARCEL_METERS) * BASE_PX_PER_PARCEL
  return (
    <img
      className={styles.tile}
      src={tile.url}
      alt=""
      draggable={false}
      width={px}
      height={px}
      style={{ left: topLeft.x, top: topLeft.y }}
    />
  )
}
