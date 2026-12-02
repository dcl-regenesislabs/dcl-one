import { configureStore } from '@reduxjs/toolkit';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { misc } from '#preload';
import type { AuthIdentity } from '/@/lib/identity';
import type { Info } from '/@/lib/deploy';

import { deploymentLogMiddleware } from './deploymentLog';
import { deploy, executeDeployment, statusRegistryPolled, type Deployment } from './slice';

const createStore = () =>
  configureStore({
    reducer: { noop: (state: null = null) => state },
    middleware: getDefaultMiddleware =>
      getDefaultMiddleware({ serializableCheck: false }).concat(deploymentLogMiddleware),
  });

const arg = { identity: {} as AuthIdentity, deployment: { path: '/scenes/a' } as Deployment };
const REGISTRY = 'https://asset-bundle-registry-abgen.decentraland.org';

describe('deploymentLogMiddleware', () => {
  beforeEach(() => {
    vi.mocked(misc.logDeployment).mockResolvedValue(undefined);
  });

  afterEach(() => {
    vi.clearAllMocks();
  });

  describe('when a content server accepts a world publish', () => {
    it('should log the scene, its target and the deployed entity', () => {
      const info = {
        title: 'Punkland',
        rootCID: 'bafyroot',
        isWorld: true,
        baseParcel: '0,0',
      } as Info;
      createStore().dispatch(deploy.fulfilled({ info } as never, 'request', arg));

      expect(misc.logDeployment).toHaveBeenCalledWith({
        outcome: 'published',
        title: 'Punkland',
        rootCID: 'bafyroot',
        target: 'world',
        baseParcel: '0,0',
      });
    });
  });

  describe('when a publish fails', () => {
    it('should log the error', () => {
      createStore().dispatch(
        deploy.rejected(new Error('Request timed out'), 'request', arg, undefined),
      );

      expect(misc.logDeployment).toHaveBeenCalledWith({
        outcome: 'failed',
        error: 'Error: Request timed out',
      });
    });
  });

  describe('when a run starts reading its status from a registry', () => {
    it('should log the entity and the registry', () => {
      createStore().dispatch(
        statusRegistryPolled({ requestId: 'run-1', rootCID: 'bafyroot', registry: REGISTRY }),
      );

      expect(misc.logDeployment).toHaveBeenCalledWith({
        outcome: 'status',
        rootCID: 'bafyroot',
        registry: REGISTRY,
        result: 'polling',
      });
    });
  });

  describe('when a run that polled a registry ends', () => {
    let store: ReturnType<typeof createStore>;

    beforeEach(() => {
      store = createStore();
      store.dispatch(
        statusRegistryPolled({ requestId: 'run-1', rootCID: 'bafyroot', registry: REGISTRY }),
      );
      vi.mocked(misc.logDeployment).mockClear();
    });

    it('should log the final status with the registry it came from', () => {
      store.dispatch(
        executeDeployment.fulfilled(
          {
            info: {} as Info,
            componentsStatus: { catalyst: 'complete', assetBundle: 'complete' },
          },
          'run-1',
          '/scenes/a',
        ),
      );

      expect(misc.logDeployment).toHaveBeenCalledWith({
        outcome: 'status',
        rootCID: 'bafyroot',
        registry: REGISTRY,
        result: 'complete',
      });
    });

    it('should log why the status could not be read', () => {
      store.dispatch(
        executeDeployment.rejected(null, 'run-1', '/scenes/a', {
          name: 'REGISTRY_UNREACHABLE',
          message: 'No answer',
        } as never),
      );

      expect(misc.logDeployment).toHaveBeenCalledWith({
        outcome: 'status',
        rootCID: 'bafyroot',
        registry: REGISTRY,
        result: 'REGISTRY_UNREACHABLE: No answer',
      });
    });
  });

  describe('when a run ends without having polled a registry', () => {
    it('should not log a status', () => {
      createStore().dispatch(
        executeDeployment.rejected(new Error('Upload failed'), 'run-2', '/scenes/a'),
      );

      expect(misc.logDeployment).not.toHaveBeenCalled();
    });
  });
});
