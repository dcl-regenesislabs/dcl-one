import { beforeEach, describe, expect, it, vi } from 'vitest';

const positions = new Float32Array([0, 0, 0, 1, 0, 0, 0, 1, 0]);
const gltfWithBuffer = (uri: string) => ({
  asset: { version: '2.0' },
  scene: 0,
  scenes: [{ nodes: [0] }],
  nodes: [{ mesh: 0 }],
  meshes: [{ primitives: [{ attributes: { POSITION: 0 } }] }],
  accessors: [
    { bufferView: 0, componentType: 5126, count: 3, type: 'VEC3', max: [1, 1, 0], min: [0, 0, 0] },
  ],
  bufferViews: [{ buffer: 0, byteLength: positions.byteLength }],
  buffers: [{ uri, byteLength: positions.byteLength }],
});

const encode = (value: unknown) => new TextEncoder().encode(JSON.stringify(value));

const files = vi.hoisted(() => new Map<string, Uint8Array>());

vi.mock('../../../redux/data-layer', () => {
  const read = (path: string) => {
    const content = files.get(path);
    if (!content) throw new Error(`no file ${path}`);
    return content;
  };
  return {
    getDataLayerInterface: () => ({
      getFile: async ({ path }: { path: string }) => ({ content: read(path) }),
      getAssetData: async ({ path }: { path: string }) => ({ data: read(path) }),
    }),
  };
});

import { getResourcesFromModels } from './get-resources';

describe('getResourcesFromModels', () => {
  describe('when no renderer scene is loaded', () => {
    beforeEach(() => {
      files.clear();
    });

    describe('and a model loads a file from beside it', () => {
      it('should list that file', async () => {
        files.set('assets/models/triangle.gltf', encode(gltfWithBuffer('triangle.bin')));
        files.set('assets/models/triangle.bin', new Uint8Array(positions.buffer));

        const resources = await getResourcesFromModels(['assets/models/triangle.gltf']);

        expect(resources).toEqual(['assets/models/triangle.bin']);
      });
    });

    describe('and the URI of a file is percent-encoded', () => {
      it('should read and list the file under its decoded name', async () => {
        files.set('assets/models/fabric.gltf', encode(gltfWithBuffer('fabric%20normal.bin')));
        files.set('assets/models/fabric normal.bin', new Uint8Array(positions.buffer));

        const resources = await getResourcesFromModels(['assets/models/fabric.gltf']);

        expect(resources).toEqual(['assets/models/fabric normal.bin']);
      });
    });

    describe('and the URI of a file climbs out with an encoded backslash', () => {
      it('should list the file by its resolved path, with no ".." or "\\" left', async () => {
        files.set('custom/foo/model.gltf', encode(gltfWithBuffer('..%5Cother_item%5Ctri.bin')));
        files.set('custom/other_item/tri.bin', new Uint8Array(positions.buffer));

        const resources = await getResourcesFromModels(['custom/foo/model.gltf']);

        expect(resources).toEqual(['custom/other_item/tri.bin']);
      });
    });

    describe('and the model is exported again with a new file in place of the old one', () => {
      it('should list only the files the latest load read', async () => {
        files.set('assets/models/triangle.gltf', encode(gltfWithBuffer('old.bin')));
        files.set('assets/models/old.bin', new Uint8Array(positions.buffer));
        await getResourcesFromModels(['assets/models/triangle.gltf']);

        files.set('assets/models/triangle.gltf', encode(gltfWithBuffer('new.bin')));
        files.delete('assets/models/old.bin');
        files.set('assets/models/new.bin', new Uint8Array(positions.buffer));

        const resources = await getResourcesFromModels(['assets/models/triangle.gltf']);

        expect(resources).toEqual(['assets/models/new.bin']);
      });
    });
  });
});
