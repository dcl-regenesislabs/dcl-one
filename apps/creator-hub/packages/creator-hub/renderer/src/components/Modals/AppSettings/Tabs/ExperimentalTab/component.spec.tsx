import { fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { env, misc } from '#preload';

import type { AppSettings } from '/shared/types/settings';

import { TestProviders } from '../../../../../../tests/utils/TestProviders';
import ExperimentalTab from './component';

vi.mock('/@/modules/store/translation/utils', async importOriginal => ({
  ...((await importOriginal()) as object),
  t: (id: string) => id,
}));

// The global #preload mock leaves `env.getEnv` returning nothing, so the app reads as running
// against production in every case below.
function renderTab(settings: Partial<AppSettings>) {
  const updateSettings = vi.fn();
  render(
    <TestProviders>
      <ExperimentalTab
        settings={settings as AppSettings}
        updateSettings={updateSettings}
      />
    </TestProviders>,
  );
  return { updateSettings };
}

const RESTART = 'modal.app_settings.fields.dcl_one_env.restart';
const RESTART_PENDING = 'modal.app_settings.fields.dcl_one_env.restart_pending';
const ARGUMENT_IN_USE = 'modal.app_settings.fields.dcl_one_env.argument_in_use';

describe('ExperimentalTab dcl.dev setting', () => {
  beforeEach(() => {
    vi.mocked(env.isEnvFromArgument).mockReturnValue(false);
    vi.stubEnv('DEV', false);
  });

  afterEach(() => {
    vi.unstubAllEnvs();
  });

  describe('when the creator turns it on', () => {
    it('should save the setting', () => {
      const { updateSettings } = renderTab({ scenesPath: '/scenes' });

      fireEvent.click(
        screen.getByRole('switch', { name: 'modal.app_settings.fields.dcl_one_env.toggle' }),
      );

      expect(updateSettings).toHaveBeenCalledWith({ scenesPath: '/scenes', useDclOneEnv: true });
    });
  });

  describe('when the saved setting differs from the environment the app runs', () => {
    it('should offer a restart that relaunches the app', () => {
      renderTab({ useDclOneEnv: true });

      fireEvent.click(screen.getByRole('button', { name: RESTART }));

      expect(misc.relaunch).toHaveBeenCalledTimes(1);
    });
  });

  describe('when the saved setting matches the environment the app runs', () => {
    it('should not offer a restart', () => {
      renderTab({ useDclOneEnv: false });

      expect(screen.queryByText(RESTART_PENDING)).toBeNull();
    });
  });

  describe('when an --env launch argument picked the environment', () => {
    beforeEach(() => {
      vi.mocked(env.isEnvFromArgument).mockReturnValue(true);
      renderTab({ useDclOneEnv: true });
    });

    it('should not offer a restart, which would bring the argument back', () => {
      expect(screen.queryByText(RESTART_PENDING)).toBeNull();
    });

    it('should say the argument sets the environment', () => {
      expect(screen.getByText(ARGUMENT_IN_USE)).toBeTruthy();
    });
  });

  describe('when the app runs in watch mode', () => {
    it('should ask for a restart without a button, since a relaunch would find no dev server', () => {
      vi.stubEnv('DEV', true);
      renderTab({ useDclOneEnv: true });

      expect(screen.getByText(RESTART_PENDING)).toBeTruthy();
      expect(screen.queryByRole('button', { name: RESTART })).toBeNull();
    });
  });
});
