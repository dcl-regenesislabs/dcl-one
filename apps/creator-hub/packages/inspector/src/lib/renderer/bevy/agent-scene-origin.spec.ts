import { resolveSceneOriginParcel, sceneOffsetOf } from '../../../../agents/bevy/src/scene-origin';

// The Stage scene from the bug report: base -21,-6 inside parcels x -26..-9, y -6..9.
const stageParcels = [
  { x: -26, y: -6 },
  { x: -21, y: -6 },
  { x: -9, y: 9 },
];
const stageBase = { x: -21, y: -6 };

describe('resolveSceneOriginParcel', () => {
  describe('when the inspector has sent the base parcel', () => {
    it('should use the base parcel, not the parcels south-west corner', () => {
      expect(resolveSceneOriginParcel(stageParcels, stageBase)).toEqual(stageBase);
    });

    it('should use the base parcel before the engine has listed the parcels', () => {
      expect(resolveSceneOriginParcel([], stageBase)).toEqual(stageBase);
    });
  });

  describe('when the base parcel is not known yet', () => {
    it('should fall back to the parcels south-west corner', () => {
      expect(resolveSceneOriginParcel(stageParcels, null)).toEqual({ x: -26, y: -6 });
    });

    it('should return null when no parcels are known either', () => {
      expect(resolveSceneOriginParcel([], null)).toBeNull();
    });
  });

  describe('when the base parcel is the south-west corner', () => {
    it('should resolve the same origin with or without the base', () => {
      const parcels = [
        { x: 3, y: 4 },
        { x: 4, y: 4 },
        { x: 3, y: 5 },
      ];
      const base = { x: 3, y: 4 };
      expect(resolveSceneOriginParcel(parcels, base)).toEqual(
        resolveSceneOriginParcel(parcels, null),
      );
    });
  });
});

describe('sceneOffsetOf', () => {
  it('should place the origin parcel 16 m per parcel along x and z', () => {
    expect(sceneOffsetOf(stageBase)).toEqual({ x: -336, y: 0, z: -96 });
  });

  describe('when a spawn point is placed in front of an entity of the Stage scene', () => {
    it('should put the spawn marker and the entity at the same engine-world position', () => {
      // The engine places entity Transforms and spawn points relative to the base parcel.
      const entityLocalX = 64;
      const engineWorldX = stageBase.x * 16 + entityLocalX;
      const origin = resolveSceneOriginParcel(stageParcels, stageBase)!;
      expect(sceneOffsetOf(origin).x + entityLocalX).toBe(engineWorldX);
    });

    it('should save a marker dragged onto the entity 80 m too far east with the south-west corner as origin', () => {
      // What the agent did before it knew the base: the reported bug.
      const engineWorldX = stageBase.x * 16 + 64;
      const origin = resolveSceneOriginParcel(stageParcels, null)!;
      const savedLocalX = engineWorldX - sceneOffsetOf(origin).x;
      expect(savedLocalX).toBe(144);
    });
  });
});
