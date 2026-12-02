import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { Project } from '/shared/types/projects';
import { PACKAGES } from '/shared/types/pkg';
import { DEPENDENCY_UPDATE_STRATEGY } from '/shared/types/settings';

import { fs, npm, pkg, workspace } from '#preload';

import { createTestStore } from '../../../../tests/utils/testStore';
import { FORCE_UPDATE_TAG } from './utils';
import { actions as workspaceActions } from '.';

const PROJECT: Project = {
  id: 'test-project',
  path: '/test/scene',
  title: 'Test scene',
  thumbnail: '',
  layout: { rows: 1, cols: 1 },
  scene: { base: '0,0', parcels: ['0,0'] },
  createdAt: 0,
  updatedAt: 0,
  publishedAt: 0,
  size: 0,
  dependencyAvailableUpdates: {},
  info: { id: 'test-project', skipPublishWarning: false },
};

const FORCED_PACKAGES = [
  `${PACKAGES.SDK_PACKAGE}@${FORCE_UPDATE_TAG}`,
  `${PACKAGES.JS_RUNTIME}@${FORCE_UPDATE_TAG}`,
];

const storeWithStrategy = (strategy: DEPENDENCY_UPDATE_STRATEGY) => {
  const store = createTestStore();
  store.dispatch(
    workspaceActions.getWorkspace.fulfilled(
      {
        ...store.getState().workspace,
        settings: { ...store.getState().workspace.settings, dependencyUpdateStrategy: strategy },
      },
      'request-id',
    ),
  );
  return store;
};

const openExistingScene = (strategy: DEPENDENCY_UPDATE_STRATEGY) => {
  vi.mocked(fs.exists).mockResolvedValue(true);
  vi.mocked(workspace.hasNodeModules).mockResolvedValue(true);
  vi.mocked(workspace.getOutdatedPackages).mockResolvedValue({});
  return storeWithStrategy(strategy).dispatch(workspaceActions.runProject(PROJECT)).unwrap();
};

describe.each([DEPENDENCY_UPDATE_STRATEGY.NOTIFY, DEPENDENCY_UPDATE_STRATEGY.DO_NOTHING])(
  'when an existing scene with SDK 7.35.0 is opened under the %s strategy',
  strategy => {
    beforeEach(async () => {
      vi.mocked(pkg.getPackageVersion).mockResolvedValue('7.35.0');
      await openExistingScene(strategy);
    });

    it('should install the forced SDK and runtime', () => {
      expect(npm.install).toHaveBeenCalledWith(PROJECT.path, FORCED_PACKAGES);
    });
  },
);

describe('when the forced update of an existing scene with SDK 7.35.0 fails', () => {
  let store: ReturnType<typeof createTestStore>;
  let opened: Promise<unknown>;

  beforeEach(async () => {
    vi.mocked(pkg.getPackageVersion).mockResolvedValue('7.35.0');
    vi.mocked(npm.install).mockRejectedValueOnce(new Error('offline'));
    vi.mocked(fs.exists).mockResolvedValue(true);
    vi.mocked(workspace.hasNodeModules).mockResolvedValue(true);
    vi.mocked(workspace.getOutdatedPackages).mockResolvedValue({});
    store = storeWithStrategy(DEPENDENCY_UPDATE_STRATEGY.NOTIFY);
    opened = store.dispatch(workspaceActions.runProject(PROJECT)).unwrap();
    await opened.catch(() => undefined);
  });

  it('should still open the scene', async () => {
    await expect(opened).resolves.toBeDefined();
  });

  it('should not show an install error', () => {
    expect(store.getState().snackbar.notifications).not.toContainEqual(
      expect.objectContaining({ severity: 'error' }),
    );
  });

  it('should still check for outdated packages', () => {
    expect(workspace.getOutdatedPackages).toHaveBeenCalledWith(PROJECT.path);
  });
});

describe('when the forced update of a new scene with SDK 7.35.0 fails', () => {
  let installed: Promise<unknown>;

  beforeEach(async () => {
    vi.mocked(pkg.getPackageVersion).mockResolvedValue('7.35.0');
    vi.mocked(npm.install)
      .mockResolvedValueOnce(undefined)
      .mockRejectedValueOnce(new Error('offline'));
    installed = createTestStore()
      .dispatch(workspaceActions.installProject({ path: PROJECT.path }))
      .unwrap();
    await installed.catch(() => undefined);
  });

  it('should still finish the scene install', async () => {
    await expect(installed).resolves.toBeUndefined();
  });

  it('should still prepare the context files', () => {
    expect(npm.getContextFiles).toHaveBeenCalledWith(PROJECT.path);
  });
});

describe('when an existing scene with an older SDK is opened', () => {
  beforeEach(async () => {
    vi.mocked(pkg.getPackageVersion).mockResolvedValue('7.34.0');
    await openExistingScene(DEPENDENCY_UPDATE_STRATEGY.NOTIFY);
  });

  it('should not install anything', () => {
    expect(npm.install).not.toHaveBeenCalled();
  });
});

describe('when a new scene installs SDK 7.35.0', () => {
  beforeEach(async () => {
    vi.mocked(pkg.getPackageVersion).mockResolvedValue('7.35.0');
    await createTestStore()
      .dispatch(workspaceActions.installProject({ path: PROJECT.path }))
      .unwrap();
  });

  it('should install the forced SDK and runtime after the scene install', () => {
    expect(vi.mocked(npm.install).mock.calls).toEqual([
      [PROJECT.path, undefined],
      [PROJECT.path, FORCED_PACKAGES],
    ]);
  });
});
