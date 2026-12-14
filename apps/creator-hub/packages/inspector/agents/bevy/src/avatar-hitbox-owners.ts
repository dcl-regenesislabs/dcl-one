/**
 * Which NPC each hitbox drawn by avatar-hitboxes.ts stands for. Kept apart so the gizmo's pick
 * handler can read it without importing avatar-hitboxes.ts, which imports the gizmo.
 */

/**
 * The collider mesh name inside `assets/avatar_hitbox.glb`. The engine reports a glTF collider's
 * mesh name with each raycast hit, and that is how a hitbox is told apart: hits on the agent's
 * scene and the inspected scene carry no scene, and both number their entities from 512, so a
 * hitbox and a model can share an id.
 */
export const AVATAR_HITBOX_MESH = 'editor_avatar_hitbox_collider';

const ownerOf = new Map<number, number>();

export function registerAvatarHitbox(hitbox: number, entity: number): void {
  ownerOf.set(hitbox, entity);
}

export function clearAvatarHitboxOwners(): void {
  ownerOf.clear();
}

/**
 * The scene entity a raycast hit on entity `id` stands for: the NPC when the hit is on a hitbox,
 * the hit entity itself otherwise, and null for a hitbox already dropped (nothing to pick).
 */
export function resolveAvatarHitbox(id: number, meshName: string | undefined): number | null {
  if (meshName !== AVATAR_HITBOX_MESH) return id;
  return ownerOf.get(id) ?? null;
}
