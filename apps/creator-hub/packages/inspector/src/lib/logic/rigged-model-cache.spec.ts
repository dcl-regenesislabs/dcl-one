import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { ReadFileRange } from './rigged-model-cache';
import {
  detectRiggedModel,
  forgetRiggedModels,
  onRiggedModelsForgotten,
} from './rigged-model-cache';

/** A GLB whose JSON chunk is `json`, with no binary chunk. */
function glb(json: object): Uint8Array {
  const text = new TextEncoder().encode(JSON.stringify(json));
  const padded = new Uint8Array(Math.ceil(text.length / 4) * 4).fill(0x20);
  padded.set(text);
  const bytes = new Uint8Array(20 + padded.length);
  const view = new DataView(bytes.buffer);
  view.setUint32(0, 0x46546c67, true);
  view.setUint32(4, 2, true);
  view.setUint32(8, bytes.length, true);
  view.setUint32(12, padded.length, true);
  view.setUint32(16, 0x4e4f534a, true);
  bytes.set(padded, 20);
  return bytes;
}

const wearable = (mesh: string) =>
  glb({ nodes: [{ name: 'Avatar_Hips' }], skins: [{ joints: [0] }], meshes: [{ name: mesh }] });

/** A reader over `files`, keyed by path. */
function reader(files: Record<string, Uint8Array>) {
  return vi.fn<ReadFileRange>(async (path, offset, length) => {
    const file = files[path];
    if (!file) throw new Error(`No file ${path}`);
    return file.slice(offset, offset + length);
  });
}

describe('detectRiggedModel', () => {
  beforeEach(() => {
    forgetRiggedModels();
  });

  describe('when the same file is asked about twice', () => {
    it('should read it once', async () => {
      const read = reader({ 'assets/suit.glb': wearable('Suit_uBody') });

      const first = await detectRiggedModel('assets/suit.glb', read);
      const second = await detectRiggedModel('assets/suit.glb', read);

      expect(first).toEqual({ suggestedCategory: 'upper_body' });
      expect(second).toBe(first);
      expect(read).toHaveBeenCalledTimes(1);
    });
  });

  describe('when a file changes and its answer is forgotten', () => {
    it('should read that file again and keep the answers for the others', async () => {
      const files = {
        'assets/suit.glb': wearable('Suit_uBody'),
        'assets/boots.glb': wearable('Boots'),
      };
      const read = reader(files);
      await detectRiggedModel('assets/suit.glb', read);
      await detectRiggedModel('assets/boots.glb', read);
      files['assets/suit.glb'] = wearable('Suit_Pants');

      forgetRiggedModels(['assets/suit.glb']);

      await expect(detectRiggedModel('assets/suit.glb', read)).resolves.toEqual({
        suggestedCategory: 'lower_body',
      });
      await detectRiggedModel('assets/boots.glb', read);
      expect(read.mock.calls.map(([path]) => path)).toEqual([
        'assets/suit.glb',
        'assets/boots.glb',
        'assets/suit.glb',
      ]);
    });

    it('should tell the listeners which files changed', () => {
      const listener = vi.fn();
      const unsubscribe = onRiggedModelsForgotten(listener);

      forgetRiggedModels(['assets/suit.glb']);
      forgetRiggedModels();
      unsubscribe();
      forgetRiggedModels();

      expect(listener.mock.calls).toEqual([[['assets/suit.glb']], [undefined]]);
    });
  });

  describe('when every answer is forgotten', () => {
    it('should read each file again', async () => {
      const read = reader({ 'assets/suit.glb': wearable('Suit_uBody') });
      await detectRiggedModel('assets/suit.glb', read);

      forgetRiggedModels();
      await detectRiggedModel('assets/suit.glb', read);

      expect(read).toHaveBeenCalledTimes(2);
    });
  });

  describe('when a read fails', () => {
    it('should answer undefined and read the file again next time', async () => {
      const read = reader({});

      await expect(detectRiggedModel('assets/missing.glb', read)).resolves.toBeUndefined();
      await detectRiggedModel('assets/missing.glb', read);

      expect(read).toHaveBeenCalledTimes(2);
    });

    it('should not drop the answer of a read that started after the file changed', async () => {
      let failFirst!: (error: Error) => void;
      const read = vi
        .fn<ReadFileRange>()
        .mockImplementationOnce(() => new Promise((_, reject) => (failFirst = reject)))
        .mockImplementation(async () => wearable('Suit_uBody'));
      const stale = detectRiggedModel('assets/suit.glb', read);
      forgetRiggedModels(['assets/suit.glb']);
      const fresh = detectRiggedModel('assets/suit.glb', read);

      failFirst(new Error('the file was being written'));
      await stale;
      await fresh;
      await detectRiggedModel('assets/suit.glb', read);

      expect(read).toHaveBeenCalledTimes(2);
    });
  });

  describe('when many files are asked about at once', () => {
    it('should read at most three at a time', async () => {
      let open = 0;
      let most = 0;
      const read = vi.fn<ReadFileRange>(async () => {
        open++;
        most = Math.max(most, open);
        await new Promise(resolve => setTimeout(resolve, 1));
        open--;
        return wearable('Hat');
      });

      await Promise.all(
        Array.from({ length: 10 }, (_, i) => detectRiggedModel(`assets/m${i}.glb`, read)),
      );

      expect(read).toHaveBeenCalledTimes(10);
      expect(most).toBe(3);
    });
  });
});
