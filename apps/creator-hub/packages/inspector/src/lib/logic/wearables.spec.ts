import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { describe, expect, it } from 'vitest';

import {
  BODY_SHAPE_A,
  BODY_SHAPE_B,
  BASE_OUTFITS,
  canonicalBodyShape,
  getBaseOutfit,
  getBaseOutfitUrns,
  getSceneWearableCategory,
  getSceneWearableName,
  isSceneWearablePath,
  swapBaseOutfit,
} from './wearables';

describe('scene wearable paths', () => {
  describe('when the file is named name_category.glb', () => {
    it('should take the category from the name', () => {
      expect(getSceneWearableCategory('assets/scene/cap_hat.glb')).toBe('hat');
      expect(getSceneWearableName('assets/scene/cap_hat.glb')).toBe('cap');
    });
  });

  describe('when the category has an underscore', () => {
    it('should keep the whole category', () => {
      expect(getSceneWearableCategory('denim_jacket_upper_body.glb')).toBe('upper_body');
      expect(getSceneWearableName('denim_jacket_upper_body.glb')).toBe('denim_jacket');
    });
  });

  describe('when one category ends another', () => {
    it('should take the longer one', () => {
      expect(getSceneWearableCategory('beard_facial_hair.glb')).toBe('facial_hair');
      expect(getSceneWearableCategory('crown_top_head.glb')).toBe('top_head');
    });
  });

  describe('when the extension is upper case', () => {
    it('should still read the category', () => {
      expect(getSceneWearableCategory('Robot_SKIN.GLB')).toBe('skin');
    });
  });

  describe('when the file is not a wearable', () => {
    it.each([
      'chair.glb',
      'hat.glb',
      '_hat.glb',
      'cap_hat.gltf',
      'cap_hat.png',
      'cap_body_shape.glb',
      'iris_eyes.glb',
      'brow_eyebrows.glb',
      'smile_mouth.glb',
    ])('should not read %s as one', path => {
      expect(isSceneWearablePath(path)).toBe(false);
    });
  });

  describe('when the path is in a form explorers skip', () => {
    it.each([
      '/assets/cap_hat.glb',
      './assets/cap_hat.glb',
      '../cap_hat.glb',
      'assets\\cap_hat.glb',
      'https://example.com/cap_hat.glb',
      'assets/cap_hat.glb?v=2',
      'assets/cap_hat.glb ',
    ])('should not read %s as a wearable', path => {
      expect(isSceneWearablePath(path)).toBe(false);
    });
  });
});

describe('swapBaseOutfit', () => {
  describe('when the body shape changes', () => {
    it("should swap the old body's base items and keep the rest", () => {
      const hat = 'urn:decentraland:matic:collections-v2:0xabc:2';
      const outfit = [...getBaseOutfitUrns(BODY_SHAPE_B), hat];
      expect(swapBaseOutfit(outfit, BODY_SHAPE_A)).toEqual([
        ...getBaseOutfitUrns(BODY_SHAPE_A),
        hat,
      ]);
    });
  });
});

describe('body shapes', () => {
  describe('when a body shape is spelled in other casing', () => {
    it('should be read as that body, as explorers read it', () => {
      const lower = BODY_SHAPE_A.toLowerCase();
      expect(canonicalBodyShape(lower)).toBe(BODY_SHAPE_A);
      expect(getBaseOutfit(lower)).toBe(BASE_OUTFITS[BODY_SHAPE_A]);
    });
  });
});

/** The Bevy explorer's source, when this package is built inside the dcl-one tree. */
function findExplorerFile(relative: string): string | undefined {
  for (let dir = process.cwd(); dir !== dirname(dir); dir = dirname(dir)) {
    const file = join(dir, 'rendering/bevy-explorer/source', relative);
    if (existsSync(file)) return file;
  }
  return undefined;
}

const BASE_WEARABLES_RS = findExplorerFile('crates/collectibles/src/base_wearables.rs');

describe.skipIf(!BASE_WEARABLES_RS)('BASE_OUTFITS', () => {
  // The Bevy explorer lists each body's default outfit in `default_wearables`, with the items past
  // the face commented out. The NPC base outfit copies that list, so the two must not drift.
  const source = BASE_WEARABLES_RS ? readFileSync(BASE_WEARABLES_RS, 'utf8') : '';
  const body = source.slice(source.indexOf('pub fn default_wearables'));
  const listFor = (bodyShape: string) => {
    const head = `"${bodyShape.toLowerCase()}" =>`;
    const arm = body.slice(body.indexOf(head) + head.length);
    const list = arm.slice(0, arm.indexOf(']'));
    return [...list.matchAll(/"(urn:decentraland:off-chain:base-avatars:[^"]+)"/g)].map($ =>
      $[1].toLowerCase(),
    );
  };

  it.each([BODY_SHAPE_A, BODY_SHAPE_B])('should match the explorer outfit of %s', bodyShape => {
    const ours = Object.values(BASE_OUTFITS[bodyShape]).map($ => $!.toLowerCase());
    expect(new Set(ours)).toEqual(new Set(listFor(bodyShape)));
  });
});
