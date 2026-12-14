import { describe, expect, it } from 'vitest';

import type { Project } from '/shared/types/projects';

import { npm } from '#preload';

import { createTestStore } from '../../../../tests/utils/testStore';
import { actions as workspaceActions } from '.';

const PROJECT = { id: 'test-project', path: '/test/scene' } as Project;

const COMMIT_BUILD_SDK_WITH_OUTDATED_RUNTIME = {
  ...PROJECT,
  // The outdated check skips a commit-build SDK, so only the runtime is reported.
  dependencyAvailableUpdates: { '@dcl/js-runtime': { current: '7.0.0', latest: '7.1.0' } },
} as Project;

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

  describe('when the SDK is a commit build and only the runtime is reported', () => {
    it('should leave the SDK on its build', async () => {
      const store = createTestStore();

      await store
        .dispatch(workspaceActions.updatePackages(COMMIT_BUILD_SDK_WITH_OUTDATED_RUNTIME))
        .unwrap();

      expect(npm.install).toHaveBeenCalledWith('/test/scene', ['@dcl/js-runtime@7.1.0']);
    });
  });
});

describe('updateSdk', () => {
  describe('when the outdated check found an SDK update', () => {
    it('should install the version it found', async () => {
      const store = createTestStore();

      await store
        .dispatch(
          workspaceActions.updateSdk({
            ...PROJECT,
            dependencyAvailableUpdates: { '@dcl/sdk': { current: '7.0.0', latest: '7.1.0' } },
          } as Project),
        )
        .unwrap();

      expect(npm.install).toHaveBeenCalledWith('/test/scene', ['@dcl/sdk@7.1.0']);
    });
  });

  describe('when the outdated check found nothing', () => {
    it('should install the latest SDK', async () => {
      const store = createTestStore();

      await store
        .dispatch(workspaceActions.updateSdk({ ...PROJECT, dependencyAvailableUpdates: {} }))
        .unwrap();

      expect(npm.install).toHaveBeenCalledWith('/test/scene', ['@dcl/sdk@latest']);
    });
  });

  describe('when the SDK is a commit build and only the runtime is reported', () => {
    it('should install the latest SDK beside the runtime update', async () => {
      const store = createTestStore();

      await store
        .dispatch(workspaceActions.updateSdk(COMMIT_BUILD_SDK_WITH_OUTDATED_RUNTIME))
        .unwrap();

      expect(npm.install).toHaveBeenCalledWith('/test/scene', [
        '@dcl/sdk@latest',
        '@dcl/js-runtime@7.1.0',
      ]);
    });
  });
});
