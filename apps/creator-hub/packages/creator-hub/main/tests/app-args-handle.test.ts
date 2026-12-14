import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Env } from '/shared/types/env';

const mocks = vi.hoisted(() => ({
  relaunch: vi.fn(),
  quit: vi.fn(),
  setEnvOverride: vi.fn(),
  handleDeeplink: vi.fn(),
}));

vi.mock('electron', () => ({ app: { relaunch: mocks.relaunch, quit: mocks.quit } }));
vi.mock('electron-log', () => ({ default: { info: vi.fn(), warn: vi.fn(), error: vi.fn() } }));
vi.mock('../src/modules/devtools', () => ({ openDevToolsWindow: vi.fn() }));
vi.mock('../src/modules/electron', () => ({ setEnvOverride: mocks.setEnvOverride }));
vi.mock('../src/modules/deeplink', () => ({
  handleDeeplink: mocks.handleDeeplink,
  isDeeplink: (arg: string) => arg.startsWith('decentraland-creator-hub://'),
}));

const { handleAppArguments, relaunch } = await import('../src/modules/app-args-handle');

describe('relaunch', () => {
  const argv = process.argv;

  afterEach(() => {
    process.argv = argv;
  });

  describe('when the app started from a deeplink with an --env argument', () => {
    beforeEach(() => {
      process.argv = [
        '/Applications/Creator Hub',
        '--env=dcl-one',
        'decentraland-creator-hub://open?scene=x',
      ];
      relaunch();
    });

    it('should start again with the same arguments, minus the deeplink', () => {
      expect(mocks.relaunch).toHaveBeenCalledWith({ args: ['--env=dcl-one'] });
    });

    it('should quit, so the before-quit cleanup runs first', () => {
      expect(mocks.quit).toHaveBeenCalled();
    });
  });
});

describe('handleAppArguments', () => {
  describe('when an --env argument is given', () => {
    it('should set the environment as coming from the argument', () => {
      handleAppArguments(['/Applications/Creator Hub', '--env=prod']);

      expect(mocks.setEnvOverride).toHaveBeenCalledWith(Env.PROD);
    });
  });
});
