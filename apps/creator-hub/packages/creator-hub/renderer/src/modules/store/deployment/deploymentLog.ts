import type { Middleware } from '@reduxjs/toolkit';

import { misc } from '#preload';

import type { DeploymentLogEntry } from '/shared/types/ipc';

import { deriveOverallStatus } from './utils';
import { deploy, executeDeployment, statusRegistryPolled } from './slice';

const write = (entry: DeploymentLogEntry) => misc.logDeployment(entry).catch(() => undefined);

/** The rootCID and registry each `executeDeployment` run reads its status from. */
const polling = new Map<string, { rootCID: string; registry: string }>();

/**
 * Writes each publish's outcome to the app log, which a bug report attaches: the upload, the
 * registry its status is read from, and how that status ended.
 */
export const deploymentLogMiddleware: Middleware = () => next => action => {
  const result = next(action);
  if (statusRegistryPolled.match(action)) {
    const { requestId, rootCID, registry } = action.payload;
    polling.set(requestId, { rootCID, registry });
    void write({ outcome: 'status', rootCID, registry, result: 'polling' });
  } else if (
    executeDeployment.fulfilled.match(action) ||
    executeDeployment.rejected.match(action)
  ) {
    const { requestId } = action.meta;
    const polled = polling.get(requestId);
    // A run that never polled failed before the upload finished: `deploy` logged that.
    if (polled) {
      polling.delete(requestId);
      void write({ outcome: 'status', ...polled, result: statusResult(action) });
    }
  } else if (deploy.fulfilled.match(action)) {
    const { info } = action.payload;
    void write({
      outcome: 'published',
      title: info.title,
      rootCID: info.rootCID,
      target: info.isWorld ? 'world' : 'land',
      baseParcel: info.baseParcel,
    });
  } else if (deploy.rejected.match(action)) {
    const error = (action.payload ?? action.error) as { name?: string; message?: string };
    void write({
      outcome: 'failed',
      error: [error?.name, error?.message].filter(Boolean).join(': ') || 'unknown error',
    });
  }
  return result;
};

function statusResult(
  action: ReturnType<typeof executeDeployment.fulfilled | typeof executeDeployment.rejected>,
): string {
  if (executeDeployment.fulfilled.match(action)) {
    return deriveOverallStatus(action.payload.componentsStatus);
  }
  const error = (action.payload ?? action.error) as { name?: string; message?: string };
  return [error?.name, error?.message].filter(Boolean).join(': ') || 'unknown error';
}
