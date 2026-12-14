import type { SpawnArea } from '@dcl/inspector-bevy-protocol';

/**
 * What the spawn markers (spawn-areas.ts) draw for a `set-spawn-areas`, worked out
 * without the SDK so the inspector's unit tests can import it
 * (`src/lib/renderer/bevy/agent-spawn-marker-plan.spec.ts`).
 *
 * Each spawn point draws two parts, keyed by its index in the scene metadata: its
 * avatar (with the hitbox and the area plane) and its camera-target cube. A part
 * is rebuilt only when its key changes, so selecting a spawn point, which adds or
 * removes one camera target, leaves every avatar as it is.
 */

interface Offset {
  x: number;
  y: number;
  z: number;
}

export interface SpawnMarkerParts {
  /** Spawn index → key of its avatar, hitbox and area plane. */
  avatars: Map<number, string>;
  /** Spawn index → key of its camera-target cube, for the spawn points that send one. */
  targets: Map<number, string>;
}

/** The parts to draw: none while the markers are hidden. The keys hold the scene
 * offset, so a new offset rebuilds every part in its new place. */
export function spawnMarkerParts(
  areas: SpawnArea[],
  shown: boolean,
  offset: Offset,
): SpawnMarkerParts {
  const avatars = new Map<number, string>();
  const targets = new Map<number, string>();
  if (!shown) return { avatars, targets };
  const at = [offset.x, offset.y, offset.z];
  for (const area of areas) {
    const { cameraTarget, ...avatar } = area;
    avatars.set(area.index, JSON.stringify([avatar, at]));
    if (cameraTarget) targets.set(area.index, JSON.stringify([cameraTarget, at]));
  }
  return { avatars, targets };
}

/** The drawn parts to remove (gone or changed) and the wanted ones to build (new
 * or changed). A changed part is in both lists. */
export function diffParts(
  drawn: ReadonlyMap<number, string>,
  wanted: ReadonlyMap<number, string>,
): { remove: number[]; add: number[] } {
  const remove = [...drawn].filter(([index, key]) => wanted.get(index) !== key).map(([i]) => i);
  const add = [...wanted].filter(([index, key]) => drawn.get(index) !== key).map(([i]) => i);
  return { remove, add };
}

/** The spawn point Stop teleports the player to: the one flagged default, else the
 * first. Known while the markers are hidden too. */
export function defaultSpawnArea(areas: SpawnArea[]): SpawnArea | undefined {
  return areas.find(a => a.isDefault) ?? areas[0];
}
