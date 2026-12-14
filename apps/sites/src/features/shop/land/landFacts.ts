// What the LAND page says about a LAND's surroundings (Figma land-info's Near and Road access rows, and Explore
// Nearby LAND), read from the atlas tiles the page already loads.
import { coordsId, type LandTile, type Tiles } from "@shop/land/tiles";
import { PROXIMITY_MAX_DISTANCE } from "@shop/land/proximity";

type Coord = { x: number; y: number };

const manhattan = (a: Coord, b: Coord) => Math.abs(a.x - b.x) + Math.abs(a.y - b.y);

/**
 * The parcels the LAND covers as the map draws them. For an estate (`estateId`, its token), the parcels its record
 * lists plus every atlas tile the map puts in that estate, since the index's list can lag the map; the atlas
 * highlights the same set. A parcel (`estateId` null) is just its own coordinates.
 */
export function landFootprint(tiles: Tiles | null, parcels: readonly Coord[], estateId: string | null): Coord[] {
  const out = new Map<string, Coord>();
  for (const p of parcels) out.set(coordsId(p.x, p.y), p);
  if (tiles && estateId) {
    for (const tile of Object.values(tiles)) if (tile.estateId === estateId && !out.has(tile.id)) out.set(tile.id, tile);
  }
  return [...out.values()];
}

/**
 * The plaza nearest to any of the LAND's parcels, with its name and the parcels between them (0 when adjacent), or
 * null when none is under `PROXIMITY_MAX_DISTANCE`: the reach and cut-off of `proximity.ts`, which the rent page reads.
 */
export function nearestPlaza(tiles: Tiles, parcels: readonly Coord[]): { name: string | null; distance: number } | null {
  // a plaza token's own tiles are not a plaza next to it
  const own = new Set(parcels.map((p) => coordsId(p.x, p.y)));
  let best: { tile: LandTile; d: number } | null = null;
  for (const tile of Object.values(tiles)) {
    if (tile.kind !== "plaza" || own.has(tile.id)) continue;
    for (const p of parcels) {
      const d = manhattan(p, tile) - 1;
      if (d < PROXIMITY_MAX_DISTANCE && (!best || d < best.d)) best = { tile, d: Math.max(0, d) };
    }
  }
  return best ? { name: best.tile.name, distance: best.d } : null;
}

export type Side = "North" | "East" | "South" | "West";
const SIDES: readonly [Side, number, number][] = [
  ["North", 0, 1],
  ["East", 1, 0],
  ["South", 0, -1],
  ["West", -1, 0],
];

/**
 * The sides on which a road touches the LAND: any parcel with a road tile right next to it on that side, other than
 * the LAND's own tiles (a road token is not next to itself).
 */
export function roadSides(tiles: Tiles, parcels: readonly Coord[]): Side[] {
  const own = new Set(parcels.map((p) => coordsId(p.x, p.y)));
  const sides = new Set<Side>();
  for (const p of parcels) {
    for (const [side, dx, dy] of SIDES) {
      const id = coordsId(p.x + dx, p.y + dy);
      if (!own.has(id) && tiles[id]?.kind === "road") sides.add(side);
    }
  }
  return SIDES.map(([side]) => side).filter((side) => sides.has(side));
}

/** "Yes (North & East)", "Yes (North, East & South)" or "No". */
export function roadAccessText(sides: readonly Side[]): string {
  if (!sides.length) return "No";
  const list = sides.length === 1 ? sides[0] : `${sides.slice(0, -1).join(", ")} & ${sides[sides.length - 1]}`;
  return `Yes (${list})`;
}

/** "Genesis Plaza (adjacent)", "Genesis Plaza (≈ 2 parcels)"; a nameless plaza reads "A plaza". */
export function nearText(plaza: { name: string | null; distance: number }): string {
  const name = plaza.name?.trim() || "A plaza";
  return `${name} (${plaza.distance === 0 ? "adjacent" : `≈ ${plaza.distance} ${plaza.distance === 1 ? "parcel" : "parcels"}`})`;
}

export type NearbyLand = {
  /** The tile the card stands for: an estate's nearest parcel, or the parcel itself. */
  tile: LandTile;
  /** Parcels in the estate, 1 for a lone parcel. */
  size: number;
  distance: number;
};

/**
 * LAND on sale nearest to this LAND, one card per estate, nearest first: the cards of Explore Nearby LAND. The
 * LAND itself (its parcels, or its estate) is left out.
 */
export function nearbyOnSale(tiles: Tiles, parcels: readonly Coord[], ownEstateId: string | null, limit = 10): NearbyLand[] {
  if (!parcels.length) return [];
  const own = new Set(parcels.map((p) => `${p.x},${p.y}`));
  const estateSize = new Map<string, number>();
  for (const tile of Object.values(tiles)) if (tile.estateId) estateSize.set(tile.estateId, (estateSize.get(tile.estateId) ?? 0) + 1);
  const best = new Map<string, NearbyLand>();
  for (const tile of Object.values(tiles)) {
    if (tile.price === null || own.has(tile.id) || (ownEstateId && tile.estateId === ownEstateId)) continue;
    const distance = Math.min(...parcels.map((p) => manhattan(p, tile)));
    const key = tile.estateId ? `estate:${tile.estateId}` : `parcel:${tile.id}`;
    const seen = best.get(key);
    if (!seen || distance < seen.distance) best.set(key, { tile, size: tile.estateId ? (estateSize.get(tile.estateId) ?? 1) : 1, distance });
  }
  return [...best.values()].sort((a, b) => a.distance - b.distance || a.tile.y - b.tile.y || a.tile.x - b.tile.x).slice(0, limit);
}
