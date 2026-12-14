import log from 'electron-log/main';
import { Env } from '/shared/types/env';

import { getConfig } from './config';
import { getEnvOverride, setEnvOverride } from './electron';

/**
 * Applies the "Use dcl.dev" setting as the environment override. Runs once at startup, before
 * the launch arguments are handled: an `--env` argument then replaces it, and a cold-start
 * deeplink, which can open the first window, finds the environment already set.
 */
export async function applyEnvSetting(): Promise<void> {
  if (getEnvOverride()) return;
  try {
    const { settings } = await getConfig();
    if (!settings.useDclOneEnv) return;
    log.info('[Env] Using dcl-one from the app settings');
    setEnvOverride(Env.DCL_ONE, 'setting');
  } catch (error) {
    log.warn('[Env] Could not read the environment setting', error);
  }
}
