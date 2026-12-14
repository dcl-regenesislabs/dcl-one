import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  getFile: vi.fn(async (_req: { path: string }) => ({ content: new Uint8Array([1]) })),
  engineDispose: vi.fn(),
  sceneDispose: vi.fn(),
  failing: new Set<string>(),
  inFlight: 0,
  maxInFlight: 0,
  dependencies: new Map<unknown, Set<string>>(),
}));

vi.mock('@babylonjs/core', () => ({
  NullEngine: class {
    dispose = mocks.engineDispose;
  },
  Scene: class {
    dispose = mocks.sceneDispose;
  },
}));

vi.mock('../../../redux/data-layer', () => ({
  getDataLayerInterface: () => ({ getFile: mocks.getFile }),
}));

vi.mock('./sdkComponents/gltf-container', () => ({
  collectDependencies: (scene: unknown) => {
    const dependencies = new Set<string>();
    mocks.dependencies.set(scene, dependencies);
    return dependencies;
  },
  loadAssetContainer: (
    _file: File,
    scene: unknown,
    onSuccess: () => void,
    _onProgress: unknown,
    onError: (scene: unknown, message: string) => void,
    _extension: string,
    path: string,
  ) => {
    mocks.inFlight++;
    mocks.maxInFlight = Math.max(mocks.maxInFlight, mocks.inFlight);
    setTimeout(() => {
      mocks.inFlight--;
      if (mocks.failing.has(path)) return onError(undefined, 'bad file');
      mocks.dependencies.get(scene)!.add(`${path}.bin`);
      onSuccess();
    }, 0);
  },
}));

import { getResourcesFromModels } from './get-resources';

describe('getResourcesFromModels', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.failing.clear();
    mocks.dependencies.clear();
    mocks.inFlight = 0;
    mocks.maxInFlight = 0;
  });

  describe('when a group repeats the same models across many entities', () => {
    it('should load each distinct model once, one at a time, and dispose every load', async () => {
      const trees = [
        ...Array<string>(300).fill('assets/birch.glb'),
        ...Array<string>(200).fill('assets/pine.glb'),
      ];

      const resources = await getResourcesFromModels(trees);

      expect(resources).toEqual(['assets/birch.glb.bin', 'assets/pine.glb.bin']);
      expect(mocks.getFile).toHaveBeenCalledTimes(2);
      expect(mocks.maxInFlight).toBe(1);
      expect(mocks.engineDispose).toHaveBeenCalledTimes(2);
      expect(mocks.sceneDispose).toHaveBeenCalledTimes(2);
    });
  });

  describe('when a model fails to load', () => {
    it('should dispose the load and reject naming the model', async () => {
      mocks.failing.add('assets/broken.glb');

      await expect(getResourcesFromModels(['assets/broken.glb'])).rejects.toThrow(
        'Failed to load assets/broken.glb: bad file',
      );
      expect(mocks.engineDispose).toHaveBeenCalledTimes(1);
      expect(mocks.sceneDispose).toHaveBeenCalledTimes(1);
    });
  });
});
