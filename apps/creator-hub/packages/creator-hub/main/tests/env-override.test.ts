import { describe, expect, it, vi } from 'vitest';
import { Env } from '/shared/types/env';

vi.mock('electron', () => ({ app: {}, BrowserWindow: {}, clipboard: {}, dialog: {}, shell: {} }));
vi.mock('electron-log/main', () => ({ default: { info: vi.fn(), warn: vi.fn() } }));

const { getEnvOverride, isEnvFromArgument, setEnvOverride } = await import(
  '../src/modules/electron'
);

describe('environment override', () => {
  describe('when the settings set it and an --env argument then replaces it', () => {
    it('should keep the argument and report it as coming from one', () => {
      setEnvOverride(Env.DCL_ONE, 'setting');
      expect(isEnvFromArgument()).toBe(false);

      setEnvOverride(Env.PROD);

      expect(getEnvOverride()).toBe(Env.PROD);
      expect(isEnvFromArgument()).toBe(true);
    });
  });

  describe('when it is cleared', () => {
    it('should report no override and no argument', () => {
      setEnvOverride(null);

      expect(getEnvOverride()).toBeNull();
      expect(isEnvFromArgument()).toBe(false);
    });
  });
});
