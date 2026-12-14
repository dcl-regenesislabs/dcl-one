import {
  engine,
  Transform,
  MeshRenderer,
  MeshCollider,
  ColliderLayer,
  Material,
  GltfContainer,
} from '@dcl/sdk/ecs';
import type { Entity } from '@dcl/sdk/ecs';
import { Vector3, Quaternion, Color3, Color4 } from '@dcl/sdk/math';
import type { SpawnArea } from '@dcl/inspector-bevy-protocol';

import { getSceneOffset } from './gizmo';
import { registerSpawnMarker, unregisterSpawnMarker } from './spawn-markers';
import { defaultSpawnArea, diffParts, spawnMarkerParts } from './spawn-marker-plan';

/**
 * Draw the scene's spawn points/areas in the editor (#1374), matching the Babylon
 * editor: an avatar-placeholder GLB marker at each spawn point, plus a flat
 * translucent area plane when the point defines a range (an area, not a point).
 * The inspector sends the full set (`set-spawn-areas`) whenever the scene's
 * spawnPoints metadata changes; positions are scene-local (+ sceneOffset →
 * engine-world). Multiple spawn points → multiple markers.
 *
 * The inspector posts a spawn point's camera target only while it is selected,
 * and `shown: false` while the scene is not stopped, which draws nothing. Each
 * spawn point's avatar and camera target are rebuilt only when they change
 * (spawn-marker-plan.ts).
 *
 * Rendered on the MAIN camera layer (not the gizmo overlay) so the markers sit in
 * the world like scene geometry. The avatar + camera-target markers carry pointer
 * colliders and are registered in spawn-markers so a viewport click selects the
 * spawn point / target (#2); the area plane stays non-interactive.
 */

// The avatar-placeholder GLB, bundled in the agent scene's content (assets/), the
// same model the Babylon editor uses for spawn points.
const AVATAR_GLB = 'assets/spawn_point_avatar.glb';
// Area plane hover just above ground to avoid z-fighting.
const AREA_Y = 0.02;
const DEFAULT_COLOR = Color3.create(0.3, 1, 0.4);
const AREA_COLOR = Color3.create(0.3, 0.7, 1);
// The camera-target marker: a small cube (matching Babylon's createCameraTargetCube).
const CAMERA_TARGET_COLOR = Color3.create(1, 0.75, 0.2);
const CAMERA_TARGET_SIZE = 0.4;
// The avatar's clickable hitbox extent (a humanoid ~1.8m tall, ~0.8m wide).
const AVATAR_HITBOX_W = 0.8;
const AVATAR_HITBOX_H = 1.9;
// A flat plane is authored in the XY plane; rotate -90° about X to lay it flat.
const FLAT = Quaternion.fromEulerDegrees(90, 0, 0);

/** The entities drawn for one part of a spawn point, and the key they were drawn from. */
interface DrawnPart {
  key: string;
  entities: Entity[];
}

// Spawn index → its drawn avatar (avatar, hitbox, area plane) and camera-target cube.
const drawnAvatars = new Map<number, DrawnPart>();
const drawnTargets = new Map<number, DrawnPart>();

// The last set the inspector sent, redrawn when the scene offset changes.
let lastAreas: SpawnArea[] = [];
let lastShown = true;

// The default spawn point's WORLD position (scene-local center + scene offset),
// cached from the last set-spawn-areas, drawn or not. Stop/reset teleports the
// player here so a scene reload can't leave the avatar fallen through the floor /
// stuck in terrain (#1423). Null until spawn areas arrive; falls back to the first
// area, then null.
let defaultSpawnWorld: Vector3 | null = null;

/** The default spawn point's engine-world position, or null if none is known. */
export function getDefaultSpawnWorld(): Vector3 | null {
  return defaultSpawnWorld;
}

/** Redraw the current spawn visuals at the current scene offset. */
export function redrawSpawnAreas(): void {
  setSpawnAreas(lastAreas, lastShown);
}

/** Draw `areas` while `shown`, and nothing otherwise, rebuilding only the parts
 * that changed since the last call. */
export function setSpawnAreas(areas: SpawnArea[], shown: boolean): void {
  lastAreas = areas;
  lastShown = shown;
  const offset = getSceneOffset();
  const spawn = defaultSpawnArea(areas);
  defaultSpawnWorld = spawn
    ? Vector3.add(Vector3.create(spawn.center.x, spawn.center.y, spawn.center.z), offset)
    : null;
  const wanted = spawnMarkerParts(areas, shown, offset);
  const byIndex = new Map(areas.map(area => [area.index, area]));
  reconcile(drawnAvatars, wanted.avatars, index => drawAvatar(byIndex.get(index)!, offset));
  reconcile(drawnTargets, wanted.targets, index => drawCameraTarget(byIndex.get(index)!, offset));
}

function reconcile(
  drawn: Map<number, DrawnPart>,
  wanted: Map<number, string>,
  draw: (index: number) => Entity[],
): void {
  const drawnKeys = new Map([...drawn].map(([index, part]) => [index, part.key]));
  const { remove, add } = diffParts(drawnKeys, wanted);
  for (const index of remove) {
    for (const entity of drawn.get(index)!.entities) {
      unregisterSpawnMarker(entity as number);
      engine.removeEntity(entity);
    }
    drawn.delete(index);
  }
  for (const index of add) drawn.set(index, { key: wanted.get(index)!, entities: draw(index) });
}

/** The avatar marker, its hitbox and, for a range, its area plane; the hitbox
 * first, so it is removed before its parent. */
function drawAvatar(area: SpawnArea, offset: Vector3): Entity[] {
  const worldCenter = Vector3.add(
    Vector3.create(area.center.x, area.center.y, area.center.z),
    offset,
  );

  // Avatar GLB marker at the spawn position, rotated on Y to face the camera
  // target (#4, matching Babylon's rotateAvatarToFaceTarget).
  const avatar = engine.addEntity();
  Transform.create(avatar, {
    position: worldCenter,
    rotation: Quaternion.fromEulerDegrees(0, ((area.facingY ?? 0) * 180) / Math.PI, 0),
  });
  GltfContainer.create(avatar, { src: AVATAR_GLB });
  // Pointer collider so clicking the avatar selects the spawn point (#2). A bare
  // MeshCollider.setBox is only a ~1m³ cube at the origin, so clicking the head/
  // feet missed. Use a CHILD box scaled to the avatar's full extent (~0.8m wide,
  // ~1.9m tall, centred at ~0.95m up) so the whole model is clickable. The child's
  // entity id is what the raycast returns, so register THAT id.
  const hitbox = engine.addEntity();
  Transform.create(hitbox, {
    position: Vector3.create(0, AVATAR_HITBOX_H / 2, 0),
    scale: Vector3.create(AVATAR_HITBOX_W, AVATAR_HITBOX_H, AVATAR_HITBOX_W),
    parent: avatar,
  });
  MeshCollider.setBox(hitbox, ColliderLayer.CL_POINTER);
  registerSpawnMarker(hitbox as number, { index: area.index, target: 'position' });

  // Flat translucent area plane only when the point defines a range.
  let areaEntity: Entity | null = null;
  const width = area.halfExtents.x * 2;
  const depth = area.halfExtents.z * 2;
  if (width > 0 || depth > 0) {
    areaEntity = engine.addEntity();
    Transform.create(areaEntity, {
      position: Vector3.create(worldCenter.x, worldCenter.y + AREA_Y, worldCenter.z),
      rotation: FLAT,
      scale: Vector3.create(Math.max(width, 0.01), Math.max(depth, 0.01), 1),
    });
    MeshRenderer.setPlane(areaEntity);
    const c = area.isDefault ? DEFAULT_COLOR : AREA_COLOR;
    Material.setPbrMaterial(areaEntity, {
      albedoColor: Color4.create(c.r, c.g, c.b, area.isDefault ? 0.35 : 0.25),
      emissiveColor: c,
      emissiveIntensity: 0.3,
    });
  }

  return areaEntity === null ? [hitbox, avatar] : [hitbox, avatar, areaEntity];
}

/** Camera-target marker (#3): a small cube at the target position, nested under
 * the spawn in the tree. The inspector sends a target only for the selected spawn. */
function drawCameraTarget(area: SpawnArea, offset: Vector3): Entity[] {
  if (!area.cameraTarget) return [];
  const cameraTargetEntity = engine.addEntity();
  Transform.create(cameraTargetEntity, {
    position: Vector3.add(
      Vector3.create(area.cameraTarget.x, area.cameraTarget.y, area.cameraTarget.z),
      offset,
    ),
    scale: Vector3.create(CAMERA_TARGET_SIZE, CAMERA_TARGET_SIZE, CAMERA_TARGET_SIZE),
  });
  MeshRenderer.setBox(cameraTargetEntity);
  MeshCollider.setBox(cameraTargetEntity, ColliderLayer.CL_POINTER);
  registerSpawnMarker(cameraTargetEntity as number, {
    index: area.index,
    target: 'cameraTarget',
  });
  Material.setPbrMaterial(cameraTargetEntity, {
    albedoColor: Color4.create(
      CAMERA_TARGET_COLOR.r,
      CAMERA_TARGET_COLOR.g,
      CAMERA_TARGET_COLOR.b,
      0.9,
    ),
    emissiveColor: CAMERA_TARGET_COLOR,
    emissiveIntensity: 0.5,
  });
  return [cameraTargetEntity];
}
