import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import {
  AVATAR_HITBOX_MESH,
  clearAvatarHitboxOwners,
  registerAvatarHitbox,
  resolveAvatarHitbox,
} from '../../../../agents/bevy/src/avatar-hitbox-owners';

describe('resolveAvatarHitbox', () => {
  // The agent scene and the inspected scene both number entities from 512, so the hitbox and an
  // unrelated model in the inspected scene can share an id.
  const SHARED_ID = 513;
  const NPC = 600;

  beforeEach(() => {
    registerAvatarHitbox(SHARED_ID, NPC);
  });

  afterEach(() => {
    clearAvatarHitboxOwners();
  });

  describe('when the hit is on a hitbox', () => {
    it('should resolve to the NPC the hitbox stands for', () => {
      expect(resolveAvatarHitbox(SHARED_ID, AVATAR_HITBOX_MESH)).toBe(NPC);
    });
  });

  describe('when the hit is on a model whose id equals a hitbox id', () => {
    it('should resolve to the model, not the NPC', () => {
      expect(resolveAvatarHitbox(SHARED_ID, undefined)).toBe(SHARED_ID);
    });

    it('should resolve to the model when it reports a glTF mesh name of its own', () => {
      expect(resolveAvatarHitbox(SHARED_ID, 'Chair_collider')).toBe(SHARED_ID);
    });
  });

  describe('when the hit is on a hitbox that was dropped', () => {
    beforeEach(() => {
      clearAvatarHitboxOwners();
    });

    it('should resolve to nothing', () => {
      expect(resolveAvatarHitbox(SHARED_ID, AVATAR_HITBOX_MESH)).toBeNull();
    });
  });
});
