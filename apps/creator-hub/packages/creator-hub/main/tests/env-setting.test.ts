import { beforeEach, describe, expect, it, vi } from 'vitest';
import { Env } from '/shared/types/env';

const mocks = vi.hoisted(() => ({
  getConfig: vi.fn(),
  override: { value: null as string | null, source: null as string | null },
}));

vi.mock('electron-log/main', () => ({ default: { info: vi.fn(), warn: vi.fn() } }));
vi.mock('../src/modules/config', () => ({ getConfig: mocks.getConfig }));
vi.mock('../src/modules/electron', () => ({
  getEnvOverride: () => mocks.override.value,
  setEnvOverride: (value: string | null, source: string) => {
    mocks.override.value = value;
    mocks.override.source = source;
  },
}));

const { applyEnvSetting } = await import('../src/modules/env-setting');

describe('applyEnvSetting', () => {
  beforeEach(() => {
    mocks.override.value = null;
    mocks.override.source = null;
    mocks.getConfig.mockReset();
  });

  describe('when the dcl.dev setting is on and no --env argument was given', () => {
    it('should run the app against dcl-one, marked as coming from the settings', async () => {
      mocks.getConfig.mockResolvedValue({ settings: { useDclOneEnv: true } });

      await applyEnvSetting();

      expect(mocks.override).toEqual({ value: Env.DCL_ONE, source: 'setting' });
    });
  });

  describe('when the dcl.dev setting is off or absent', () => {
    it.each([false, undefined])('should leave the environment as it is (%s)', async value => {
      mocks.getConfig.mockResolvedValue({ settings: { useDclOneEnv: value } });

      await applyEnvSetting();

      expect(mocks.override.value).toBeNull();
    });
  });

  describe('when an --env argument already set the environment', () => {
    it('should keep the argument and not read the setting', async () => {
      mocks.override.value = Env.PROD;
      mocks.getConfig.mockResolvedValue({ settings: { useDclOneEnv: true } });

      await applyEnvSetting();

      expect(mocks.override.value).toBe(Env.PROD);
      expect(mocks.getConfig).not.toHaveBeenCalled();
    });
  });

  describe('when the settings cannot be read', () => {
    it('should start with the default environment instead of failing', async () => {
      mocks.getConfig.mockRejectedValue(new Error('unreadable'));

      await expect(applyEnvSetting()).resolves.toBeUndefined();
      expect(mocks.override.value).toBeNull();
    });
  });
});
