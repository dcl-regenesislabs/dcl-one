/**
 * Where the inspected scene's local origin sits in the engine world.
 *
 * The engine places a scene's root at its BASE parcel (`scene.json` `scene.base`):
 * entity Transforms and `spawnPoints[].position` / `cameraTarget` are all relative
 * to that parcel's south-west corner. Every position on the editor bus is in that
 * same scene-local frame, so the agent adds `base × 16 m` to reach engine-world.
 *
 * The engine's `liveSceneInfo` lists a scene's parcels but not its base, so the
 * inspector sends the base (`set-scene-base`). Until it arrives, the parcels'
 * south-west corner stands in, which is right for every scene whose base is that
 * corner.
 *
 * Pure and SDK-free so the inspector's unit tests can import it
 * (`src/lib/renderer/bevy/agent-scene-origin.spec.ts`); this project has no test
 * runner of its own.
 */

export interface ParcelCoords {
  x: number;
  y: number;
}

const PARCEL_SIZE = 16;

/** The parcel whose south-west corner is scene-local (0, 0, 0), or null when
 * neither the base nor any parcel is known yet. */
export function resolveSceneOriginParcel(
  parcels: readonly ParcelCoords[],
  base: ParcelCoords | null,
): ParcelCoords | null {
  if (base) return { x: base.x, y: base.y };
  if (parcels.length === 0) return null;
  return {
    x: Math.min(...parcels.map(p => p.x)),
    y: Math.min(...parcels.map(p => p.y)),
  };
}

/** The engine-world offset of the scene-local origin parcel: world = local + offset. */
export function sceneOffsetOf(origin: ParcelCoords): { x: number; y: number; z: number } {
  return { x: origin.x * PARCEL_SIZE, y: 0, z: origin.y * PARCEL_SIZE };
}
