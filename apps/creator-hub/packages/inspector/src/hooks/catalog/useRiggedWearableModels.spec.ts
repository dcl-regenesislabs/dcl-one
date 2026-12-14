import { act, renderHook, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { GetFileRequest } from '../../lib/data-layer/proto/gen/data-layer.gen';
import { forgetRiggedModels } from '../../lib/logic/rigged-model-cache';
import { GLB_HEAD_BYTES, MAX_INSPECTED_MODELS } from '../../lib/logic/wearable-models';
import { useRiggedWearableModels } from './useRiggedWearableModels';

const mocks = vi.hoisted(() => ({ getFile: vi.fn(), getAssetData: vi.fn() }));

vi.mock('../../redux/data-layer', () => ({
  getDataLayerInterface: () => ({ getFile: mocks.getFile, getAssetData: mocks.getAssetData }),
}));

/** A GLB whose JSON chunk is `json`, followed by a binary chunk of `binBytes` bytes. */
function glb(json: object, binBytes = 0): Uint8Array {
  const text = new TextEncoder().encode(JSON.stringify(json));
  const padded = new Uint8Array(Math.ceil(text.length / 4) * 4).fill(0x20);
  padded.set(text);
  const bytes = new Uint8Array(20 + padded.length + (binBytes ? 8 + binBytes : 0));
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
  glb(
    { nodes: [{ name: 'Avatar_Hips' }], skins: [{ joints: [0] }], meshes: [{ name: mesh }] },
    1024 * 1024,
  );

let files: Record<string, Uint8Array>;

describe('useRiggedWearableModels', () => {
  beforeEach(() => {
    forgetRiggedModels();
    files = {};
    mocks.getAssetData.mockReset();
    mocks.getFile.mockReset().mockImplementation(async (req: GetFileRequest) => {
      const file = files[req.path];
      if (!file) throw new Error(`No file ${req.path}`);
      const offset = req.offset ?? 0;
      return { content: file.slice(offset, offset + (req.length ?? file.length)) };
    });
  });

  describe('when the list holds a rigged model', () => {
    it('should read only the start of the file and suggest a slot', async () => {
      files['assets/suit.glb'] = wearable('Suit_uBody');

      const { result } = renderHook(() => useRiggedWearableModels(['assets/suit.glb']));

      await waitFor(() =>
        expect(result.current.get('assets/suit.glb')).toEqual({ suggestedCategory: 'upper_body' }),
      );
      expect(mocks.getFile).toHaveBeenCalledWith({
        path: 'assets/suit.glb',
        offset: 0,
        length: GLB_HEAD_BYTES,
      });
      expect(mocks.getAssetData).not.toHaveBeenCalled();
    });
  });

  describe('when several models are found together', () => {
    it('should show them in one update', async () => {
      const paths = Array.from({ length: 12 }, (_, i) => `assets/suit_${i}.glb`);
      for (const path of paths) files[path] = wearable('Suit_uBody');
      const sizes: number[] = [];

      renderHook(() => {
        const found = useRiggedWearableModels(paths);
        sizes.push(found.size);
        return found;
      });

      await waitFor(() => expect(sizes.at(-1)).toBe(12));
      expect(new Set(sizes)).toEqual(new Set([0, 12]));
    });
  });

  describe('when a model file changes', () => {
    it('should read it again and show what it is now', async () => {
      files['assets/suit.glb'] = wearable('Suit_uBody');
      files['assets/boots.glb'] = wearable('Boots');
      const { result } = renderHook(() =>
        useRiggedWearableModels(['assets/suit.glb', 'assets/boots.glb']),
      );
      await waitFor(() => expect(result.current.size).toBe(2));

      files['assets/suit.glb'] = wearable('Suit_Pants');
      act(() => forgetRiggedModels(['assets/suit.glb']));

      await waitFor(() =>
        expect(result.current.get('assets/suit.glb')).toEqual({ suggestedCategory: 'lower_body' }),
      );
      expect(result.current.get('assets/boots.glb')).toEqual({ suggestedCategory: 'feet' });
      expect(mocks.getFile.mock.calls.map(([req]) => req.path)).toEqual([
        'assets/suit.glb',
        'assets/boots.glb',
        'assets/suit.glb',
      ]);
    });

    it('should drop it when it is no longer a rigged model', async () => {
      files['assets/suit.glb'] = wearable('Suit_uBody');
      const { result } = renderHook(() => useRiggedWearableModels(['assets/suit.glb']));
      await waitFor(() => expect(result.current.size).toBe(1));

      files['assets/suit.glb'] = glb({ nodes: [{ name: 'Door' }] });
      act(() => forgetRiggedModels(['assets/suit.glb']));

      await waitFor(() => expect(result.current.size).toBe(0));
      expect(mocks.getFile).toHaveBeenCalledTimes(2);
    });
  });

  describe('when the list holds more models than the cap', () => {
    it('should read only up to the cap', async () => {
      const paths = Array.from(
        { length: MAX_INSPECTED_MODELS + 20 },
        (_, i) => `assets/Models/model_${i}.glb`,
      );

      renderHook(() => useRiggedWearableModels(paths));

      await waitFor(() => expect(mocks.getFile).toHaveBeenCalledTimes(MAX_INSPECTED_MODELS));
      await new Promise(resolve => setTimeout(resolve, 20));
      expect(mocks.getFile).toHaveBeenCalledTimes(MAX_INSPECTED_MODELS);
    });
  });
});
