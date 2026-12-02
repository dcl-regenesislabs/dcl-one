import { describe, expect, it } from 'vitest';

import type { Project } from '/shared/types/projects';

import { npm } from '#preload';

import { createTestStore } from '../../../../tests/utils/testStore';
import { actions as workspaceActions } from '.';

const PROJECT = { id: 'test-project', path: '/test/scene' } as Project;

describe('updatePackages', () => {
  it('installs the latest version of each package with an update', async () => {
    const store = createTestStore();

    await store
      .dispatch(
        workspaceActions.updatePackages({
          ...PROJECT,
          dependencyAvailableUpdates: { '@dcl/sdk': { current: '7.0.0', latest: '7.1.0' } },
        } as Project),
      )
      .unwrap();

    expect(npm.install).toHaveBeenCalledWith('/test/scene', ['@dcl/sdk@7.1.0']);
  });

  it('runs no install when there is nothing to update', async () => {
    const store = createTestStore();

    await store
      .dispatch(workspaceActions.updatePackages({ ...PROJECT, dependencyAvailableUpdates: {} }))
      .unwrap();

    expect(npm.install).not.toHaveBeenCalled();
  });
});
