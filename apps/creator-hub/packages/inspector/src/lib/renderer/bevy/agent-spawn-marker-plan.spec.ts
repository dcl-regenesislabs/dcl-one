import type { SpawnArea } from '@dcl/inspector-bevy-protocol';

import {
  defaultSpawnArea,
  diffParts,
  spawnMarkerParts,
} from '../../../../agents/bevy/src/spawn-marker-plan';

/**
 * The editor agent draws each spawn point as two parts, its avatar and its
 * camera-target cube, and rebuilds a part only when it changes.
 */
describe('the agent spawn marker plan', () => {
  const offset = { x: 0, y: 0, z: 0 };
  const area = (index: number, extra: Partial<SpawnArea> = {}): SpawnArea => ({
    center: { x: index, y: 0, z: index },
    halfExtents: { x: 0, z: 0 },
    isDefault: false,
    index,
    facingY: 0,
    ...extra,
  });

  const changes = (before: SpawnArea[], after: SpawnArea[], afterOffset = offset) => {
    const drawn = spawnMarkerParts(before, true, offset);
    const wanted = spawnMarkerParts(after, true, afterOffset);
    return {
      avatars: diffParts(drawn.avatars, wanted.avatars),
      targets: diffParts(drawn.targets, wanted.targets),
    };
  };

  describe('when a spawn point is selected', () => {
    it('should add its camera target and leave every avatar as it is', () => {
      const target = { x: 1, y: 1, z: 5 };
      expect(changes([area(0), area(1)], [area(0), area(1, { cameraTarget: target })])).toEqual({
        avatars: { remove: [], add: [] },
        targets: { remove: [], add: [1] },
      });
    });
  });

  describe('when the selection moves to another spawn point', () => {
    it('should swap the camera targets only', () => {
      const t = { x: 1, y: 1, z: 1 };
      expect(
        changes([area(0, { cameraTarget: t }), area(1)], [area(0), area(1, { cameraTarget: t })]),
      ).toEqual({
        avatars: { remove: [], add: [] },
        targets: { remove: [0], add: [1] },
      });
    });
  });

  describe('when a spawn point moves', () => {
    it('should rebuild that avatar only', () => {
      const moved = area(1, { center: { x: 9, y: 0, z: 9 } });
      expect(changes([area(0), area(1)], [area(0), moved]).avatars).toEqual({
        remove: [1],
        add: [1],
      });
    });
  });

  describe('when the scene offset changes', () => {
    it('should rebuild every part in its new place', () => {
      const t = { x: 1, y: 1, z: 1 };
      expect(
        changes([area(0), area(1, { cameraTarget: t })], [area(0), area(1, { cameraTarget: t })], {
          x: 16,
          y: 0,
          z: 0,
        }),
      ).toEqual({
        avatars: { remove: [0, 1], add: [0, 1] },
        targets: { remove: [1], add: [1] },
      });
    });
  });

  describe('when the markers are hidden (Play) and shown again (Stop)', () => {
    it('should remove every part, then draw them all again', () => {
      const t = { x: 1, y: 1, z: 1 };
      const areas = [area(0), area(1, { cameraTarget: t })];
      const shown = spawnMarkerParts(areas, true, offset);
      const hidden = spawnMarkerParts(areas, false, offset);
      expect(hidden.avatars.size).toBe(0);
      expect(hidden.targets.size).toBe(0);
      expect(diffParts(shown.avatars, hidden.avatars)).toEqual({ remove: [0, 1], add: [] });
      expect(diffParts(hidden.avatars, shown.avatars)).toEqual({ remove: [], add: [0, 1] });
      expect(diffParts(hidden.targets, shown.targets)).toEqual({ remove: [], add: [1] });
    });
  });

  describe('the spawn point Stop teleports to', () => {
    it('should be the one flagged default, else the first', () => {
      expect(defaultSpawnArea([area(0), area(1, { isDefault: true })])?.index).toBe(1);
      expect(defaultSpawnArea([area(0), area(1)])?.index).toBe(0);
      expect(defaultSpawnArea([])).toBeUndefined();
    });
  });
});
