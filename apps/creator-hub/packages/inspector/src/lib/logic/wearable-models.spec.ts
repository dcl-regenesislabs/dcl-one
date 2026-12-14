import { describe, expect, it, vi } from 'vitest';

import type { ReadRange } from './wearable-models';
import {
  GLB_HEAD_BYTES,
  MAX_GLB_READ_BYTES,
  MAX_INSPECTED_MODELS,
  getWearableCandidates,
  inspectRiggedModel,
  isWearableCandidate,
  readRiggedModel,
  suggestCategory,
} from './wearable-models';

/** A GLB with `json` as its JSON chunk, followed by a binary chunk of `binBytes` bytes. */
function glb(json: object, binBytes = 0): Uint8Array {
  const text = new TextEncoder().encode(JSON.stringify(json));
  const padded = new Uint8Array(Math.ceil(text.length / 4) * 4).fill(0x20);
  padded.set(text);
  const bin = binBytes ? 8 + Math.ceil(binBytes / 4) * 4 : 0;
  const bytes = new Uint8Array(12 + 8 + padded.length + bin);
  const view = new DataView(bytes.buffer);
  view.setUint32(0, 0x46546c67, true);
  view.setUint32(4, 2, true);
  view.setUint32(8, bytes.length, true);
  view.setUint32(12, padded.length, true);
  view.setUint32(16, 0x4e4f534a, true);
  bytes.set(padded, 20);
  if (bin) {
    view.setUint32(20 + padded.length, bin - 8, true);
    view.setUint32(24 + padded.length, 0x004e4942, true);
  }
  return bytes;
}

/** A range reader over `file`, like the data layer's, recording what it was asked for. */
function reader(file: Uint8Array) {
  return vi.fn<ReadRange>(async (offset, length) => file.slice(offset, offset + length));
}

const rig = { nodes: [{ name: 'Avatar_Hips' }, { name: 'Armature' }], skins: [{ joints: [0] }] };

describe('inspectRiggedModel', () => {
  describe('when the model is skinned to the avatar armature with no animation', () => {
    it('should read it as a wearable and suggest a slot from its mesh names', () => {
      expect(inspectRiggedModel(glb({ ...rig, meshes: [{ name: 'Jetpack_uBody' }] }))).toEqual({
        suggestedCategory: 'upper_body',
      });
    });
  });

  describe('when it has an animation', () => {
    it('should not read it as a wearable, since it is an emote', () => {
      expect(inspectRiggedModel(glb({ ...rig, animations: [{}] }))).toBeUndefined();
    });
  });

  describe('when it has no avatar bones', () => {
    it('should not read it as a wearable', () => {
      expect(
        inspectRiggedModel(glb({ nodes: [{ name: 'Door' }], skins: [{ joints: [0] }] })),
      ).toBeUndefined();
    });
  });

  describe('when given only the header and JSON chunk of a larger model', () => {
    it('should read it without the binary chunk', () => {
      const file = glb({ ...rig, meshes: [{ name: 'M_Feet_Sneakers' }] }, 4 * 1024 * 1024);
      const jsonEnd = new DataView(file.buffer).getUint32(12, true) + 20;

      expect(inspectRiggedModel(file.subarray(0, jsonEnd))).toEqual({
        suggestedCategory: 'feet',
      });
    });
  });
});

describe('readRiggedModel', () => {
  describe('when the JSON chunk fits in the first read', () => {
    it('should read only the start of the file, never its binary chunk', async () => {
      const read = reader(glb({ ...rig, meshes: [{ name: 'Jetpack_uBody' }] }, 4 * 1024 * 1024));

      await expect(readRiggedModel(read)).resolves.toEqual({ suggestedCategory: 'upper_body' });
      expect(read.mock.calls).toEqual([[0, GLB_HEAD_BYTES]]);
    });
  });

  describe('when the JSON chunk is longer than the first read', () => {
    it('should read the rest of the JSON chunk and nothing past it', async () => {
      const nodes = [
        ...rig.nodes,
        ...Array.from({ length: 4000 }, (_, i) => ({ name: `Avatar_Bone${i}` })),
      ];
      const file = glb({ ...rig, nodes, meshes: [{ name: 'Hair_Long' }] }, 1024 * 1024);
      const jsonEnd = new DataView(file.buffer).getUint32(12, true) + 20;
      expect(jsonEnd).toBeGreaterThan(GLB_HEAD_BYTES);
      const read = reader(file);

      await expect(readRiggedModel(read)).resolves.toEqual({ suggestedCategory: 'hair' });
      expect(read.mock.calls).toEqual([
        [0, GLB_HEAD_BYTES],
        [GLB_HEAD_BYTES, jsonEnd - GLB_HEAD_BYTES],
      ]);
    });
  });

  describe('when the JSON chunk is larger than a wearable would have', () => {
    it('should give up after the first read', async () => {
      const filler = 'x'.repeat(MAX_GLB_READ_BYTES);
      const read = reader(glb({ ...rig, extras: { filler } }));

      await expect(readRiggedModel(read)).resolves.toBeUndefined();
      expect(read).toHaveBeenCalledTimes(1);
    });
  });

  describe('when the host returns the whole file instead of the range', () => {
    it('should still read the model from it', async () => {
      const file = glb({ ...rig, meshes: [{ name: 'Jetpack_uBody' }] }, 1024);
      const read = vi.fn<ReadRange>(async () => file);

      await expect(readRiggedModel(read)).resolves.toEqual({ suggestedCategory: 'upper_body' });
      expect(read).toHaveBeenCalledTimes(1);
    });
  });

  describe('when the file is not a GLB', () => {
    it('should not read it as a wearable', async () => {
      const read = reader(new TextEncoder().encode(JSON.stringify(rig)));

      await expect(readRiggedModel(read)).resolves.toBeUndefined();
      expect(read).toHaveBeenCalledTimes(1);
    });
  });
});

describe('suggestCategory', () => {
  it('should read the slot wearable meshes are usually named after', () => {
    expect(suggestCategory(['M_Feet_Sneakers'])).toBe('feet');
    expect(suggestCategory(['Beard_FacialHair'])).toBe('facial_hair');
    expect(suggestCategory(['Cube'])).toBeUndefined();
  });
});

describe('isWearableCandidate', () => {
  it('should read only GLBs whose name marks nothing, outside asset packs', () => {
    expect(isWearableCandidate('assets/Models/jetpack_suit.glb')).toBe(true);
    expect(isWearableCandidate('assets/Models/cap_hat.glb')).toBe(false);
    expect(isWearableCandidate('assets/Models/dance_emote.glb')).toBe(false);
    expect(isWearableCandidate('assets/asset-packs/chair/chair.glb')).toBe(false);
  });
});

describe('getWearableCandidates', () => {
  describe('when the list holds more candidates than the cap', () => {
    it('should keep the first ones up to the cap, after skipping the files not worth reading', () => {
      const models = Array.from(
        { length: MAX_INSPECTED_MODELS + 50 },
        (_, i) => `assets/Models/model_${i}.glb`,
      );
      const paths = ['assets/asset-packs/chair/chair.glb', 'assets/Models/cap_hat.glb', ...models];

      expect(getWearableCandidates(paths)).toEqual(models.slice(0, MAX_INSPECTED_MODELS));
    });
  });

  describe('when given a smaller limit', () => {
    it('should keep that many', () => {
      expect(getWearableCandidates(['a.glb', 'b.glb', 'c.glb'], 2)).toEqual(['a.glb', 'b.glb']);
    });
  });
});
