import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { InMemoryTransport, RPC } from '@dcl/mini-rpc';

import type { Project } from '/shared/types/projects';
import { isSceneContentPath } from '/shared/writable-path';

import { fs } from '#preload';

import { StorageRPC } from './storage';

/** The real store module boots the app on import. */
vi.mock('/@/modules/store', async () => {
  const { createTestStore } = await import('../../../tests/utils/testStore');
  return { store: createTestStore() };
});

const PROJECT = { id: 'project-id', path: '/scenes/my-scene' } as Project;

describe('StorageRPC', () => {
  let inspector: RPC<string, any, any>;

  beforeEach(() => {
    vi.mocked(fs.resolveWithin).mockImplementation(async (base, path) => `${base}/${path}`);
    vi.mocked(fs.resolveWritableWithin).mockImplementation(async (base, path) => {
      if (!isSceneContentPath(path)) throw new Error(`The editor cannot modify "${path}"`);
      return `${base}/${path}`;
    });
    const host = new InMemoryTransport();
    const iframe = new InMemoryTransport();
    host.connect(iframe);
    iframe.connect(host);
    new StorageRPC(host, {}, { project: PROJECT } as never);
    inspector = new RPC('IframeStorage', iframe);
  });

  afterEach(() => {
    vi.mocked(fs.resolveWithin).mockReset();
    vi.mocked(fs.resolveWritableWithin).mockReset();
  });

  it('writes a scene file through the writable check', async () => {
    await inspector.request('write_file', { path: 'scene.json', content: Buffer.from('{}') });

    expect(fs.resolveWritableWithin).toHaveBeenCalledWith('/scenes/my-scene', 'scene.json');
    expect(fs.writeFile).toHaveBeenCalledWith('/scenes/my-scene/scene.json', expect.anything());
  });

  it.each(['package.json', '.npmrc', 'node_modules/example/index.js'])(
    'refuses to write %s',
    async path => {
      await expect(
        inspector.request('write_file', { path, content: Buffer.from('{}') }),
      ).rejects.toThrow();

      expect(fs.writeFile).not.toHaveBeenCalled();
    },
  );

  it('refuses to delete package configuration', async () => {
    await expect(inspector.request('delete', { path: 'package-lock.json' })).rejects.toThrow();
    await expect(inspector.request('rmdir', { path: '.git' })).rejects.toThrow();

    expect(fs.rm).not.toHaveBeenCalled();
    expect(fs.rmdir).not.toHaveBeenCalled();
  });

  it('still reads package configuration', async () => {
    vi.mocked(fs.readFile).mockResolvedValue(Buffer.from('{}'));

    await inspector.request('read_file', { path: 'package.json' });

    expect(fs.resolveWritableWithin).not.toHaveBeenCalled();
    expect(fs.readFile).toHaveBeenCalledWith('/scenes/my-scene/package.json');
  });

  it('reads only the byte range the inspector asks for', async () => {
    vi.mocked(fs.readFileRange).mockResolvedValue(Buffer.from('glTF'));

    const bytes = await inspector.request('read_file_range', {
      path: 'assets/suit.glb',
      offset: 0,
      length: 4,
    });

    expect(Buffer.from(bytes).toString()).toBe('glTF');
    expect(fs.resolveWithin).toHaveBeenCalledWith('/scenes/my-scene', 'assets/suit.glb');
    expect(fs.readFileRange).toHaveBeenCalledWith('/scenes/my-scene/assets/suit.glb', 0, 4);
    expect(fs.readFile).not.toHaveBeenCalled();
  });
});
