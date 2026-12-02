import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { InMemoryTransport, RPC } from '@dcl/mini-rpc';

import type { Project } from '/shared/types/projects';

import { fs, pkg, recording } from '#preload';

import { store } from '/@/modules/store';
import { actions as workspaceActions } from '/@/modules/store/workspace';
import { setActiveRecordingSession } from '/@/modules/recording/session';

import { SceneRpcServer } from './server';

/** The real store module boots the app on import. */
vi.mock('/@/modules/store', async () => {
  const { createTestStore } = await import('../../../../tests/utils/testStore');
  return { store: createTestStore() };
});

const PROJECT = {
  id: 'project-id',
  path: '/scenes/my-scene',
  title: 'My scene',
  scene: { base: '0,0', parcels: ['0,0'] },
} as Project;

describe('SceneRpcServer notify_scene_metadata', () => {
  let inspector: RPC<string, any, any>;

  const notify = (title: string, base: string) =>
    inspector.request('notify_scene_metadata', { title, scene: { base, parcels: [base] } });
  const storedProject = () => store.getState().editor.project;

  beforeEach(async () => {
    const host = new InMemoryTransport();
    const iframe = new InMemoryTransport();
    host.connect(iframe);
    iframe.connect(host);
    store.dispatch(
      workspaceActions.createProject.fulfilled(PROJECT, 'request-id', undefined as never),
    );
    new SceneRpcServer(host, PROJECT);
    inspector = new RPC('SceneRpcOutbound', iframe);
    await notify('My scene', '0,0');
  });

  afterEach(() => {
    store.dispatch(workspaceActions.updateProject({ ...PROJECT }));
  });

  describe('when the publish dialog moved the scene and the editor then reports a new title', () => {
    beforeEach(async () => {
      store.dispatch(
        workspaceActions.updateProject({
          ...PROJECT,
          scene: { base: '50,60', parcels: ['50,60'] },
        }),
      );
      await notify('Renamed', '0,0');
    });

    it('should take the title', () => {
      expect(storedProject()?.title).toBe('Renamed');
    });

    it('should keep the parcels picked for publishing', () => {
      expect(storedProject()?.scene).toEqual({ base: '50,60', parcels: ['50,60'] });
    });
  });

  describe('when the editor reports a layout that changed', () => {
    it('should take it', async () => {
      await notify('My scene', '70,80');

      expect(storedProject()?.scene).toEqual({ base: '70,80', parcels: ['70,80'] });
    });
  });
});

describe('SceneRpcServer notify_scene_metadata from an editor that never took the pick', () => {
  let inspector: RPC<string, any, any>;

  beforeEach(() => {
    const host = new InMemoryTransport();
    const iframe = new InMemoryTransport();
    host.connect(iframe);
    iframe.connect(host);
    store.dispatch(
      workspaceActions.createProject.fulfilled(PROJECT, 'request-id', undefined as never),
    );
    new SceneRpcServer(host, PROJECT);
    inspector = new RPC('SceneRpcOutbound', iframe);
    store.dispatch(
      workspaceActions.updateProject({ ...PROJECT, scene: { base: '50,60', parcels: ['50,60'] } }),
    );
  });

  afterEach(() => {
    store.dispatch(workspaceActions.updateProject({ ...PROJECT }));
  });

  describe('when its first notice still carries the layout it opened with', () => {
    beforeEach(async () => {
      await inspector.request('notify_scene_metadata', {
        title: 'Renamed',
        scene: { parcels: ['0,0'], base: '0,0' },
      });
    });

    it('should keep the parcels picked for publishing', () => {
      expect(store.getState().editor.project?.scene).toEqual({
        base: '50,60',
        parcels: ['50,60'],
      });
    });

    it('should take the title', () => {
      expect(store.getState().editor.project?.title).toBe('Renamed');
    });
  });
});

describe('SceneRpcServer get_sdk_version', () => {
  let inspector: RPC<string, any, any>;

  beforeEach(() => {
    const host = new InMemoryTransport();
    const iframe = new InMemoryTransport();
    host.connect(iframe);
    iframe.connect(host);
    new SceneRpcServer(host, PROJECT);
    inspector = new RPC('SceneRpcOutbound', iframe);
  });

  describe('when the scene has the SDK installed', () => {
    beforeEach(() => {
      vi.mocked(pkg.getPackageVersion).mockResolvedValue('7.31.0');
    });

    it('should answer with the installed version', async () => {
      expect(await inspector.request('get_sdk_version', {})).toEqual({ version: '7.31.0' });
    });

    it('should read the @dcl/sdk of the open scene', async () => {
      await inspector.request('get_sdk_version', {});
      expect(pkg.getPackageVersion).toHaveBeenCalledWith(PROJECT.path, '@dcl/sdk');
    });
  });

  describe('when the SDK version cannot be read', () => {
    it('should answer with no version for a scene without the SDK', async () => {
      vi.mocked(pkg.getPackageVersion).mockResolvedValue(null);
      expect(await inspector.request('get_sdk_version', {})).toEqual({ version: null });
    });

    it('should answer with no version when reading it fails', async () => {
      const logError = vi.spyOn(console, 'error').mockImplementation(() => {});
      vi.mocked(pkg.getPackageVersion).mockRejectedValue(new Error('unreadable'));
      expect(await inspector.request('get_sdk_version', {})).toEqual({ version: null });
      logError.mockRestore();
    });
  });
});

describe('SceneRpcServer record_events', () => {
  let inspector: RPC<string, any, any>;
  const click = { t: 1, kind: 'click', text: 'Clicked "Play"' };

  beforeEach(() => {
    const host = new InMemoryTransport();
    const iframe = new InMemoryTransport();
    host.connect(iframe);
    iframe.connect(host);
    new SceneRpcServer(host, PROJECT);
    inspector = new RPC('SceneRpcOutbound', iframe);
  });

  afterEach(() => {
    setActiveRecordingSession(null);
  });

  describe('when a recording is running', () => {
    beforeEach(() => {
      setActiveRecordingSession('s1');
    });

    it('should send what the inspector captured to main under that session', async () => {
      await inspector.request('record_events', { events: [click] });

      expect(recording.sendEvents).toHaveBeenCalledWith('s1', [click]);
    });

    it('should drop entries that are not events', async () => {
      await inspector.request('record_events', { events: [null, click, 'nope'] });

      expect(recording.sendEvents).toHaveBeenCalledWith('s1', [click]);
    });
  });

  describe('when no recording is running', () => {
    it('should forward nothing', async () => {
      await inspector.request('record_events', { events: [click] });

      expect(recording.sendEvents).not.toHaveBeenCalled();
    });
  });
});

describe('SceneRpcServer open_directory', () => {
  let inspector: RPC<string, any, any>;

  beforeEach(() => {
    vi.mocked(fs.resolveWithin).mockImplementation(async (base, path) => `${base}/${path}`);
    vi.mocked(fs.resolveWritableWithin).mockImplementation(async (base, path) => {
      if (path.startsWith('node_modules')) throw new Error(`The editor cannot modify "${path}"`);
      return `${base}/${path}`;
    });
    vi.mocked(fs.isDirectory).mockResolvedValue(false);
    const host = new InMemoryTransport();
    const iframe = new InMemoryTransport();
    host.connect(iframe);
    iframe.connect(host);
    new SceneRpcServer(host, PROJECT);
    inspector = new RPC('SceneRpcOutbound', iframe);
  });

  afterEach(() => {
    vi.mocked(fs.resolveWithin).mockReset();
    vi.mocked(fs.resolveWritableWithin).mockReset();
    vi.mocked(fs.isDirectory).mockReset();
  });

  it('should create a missing folder through the writable check', async () => {
    await inspector.request('open_directory', { path: 'assets/new', createIfNotExists: true });

    expect(fs.mkdir).toHaveBeenCalledWith('/scenes/my-scene/assets/new');
  });

  it('should not create a folder the editor may not write', async () => {
    await expect(
      inspector.request('open_directory', { path: 'node_modules', createIfNotExists: true }),
    ).rejects.toThrow();

    expect(fs.mkdir).not.toHaveBeenCalled();
  });
});
