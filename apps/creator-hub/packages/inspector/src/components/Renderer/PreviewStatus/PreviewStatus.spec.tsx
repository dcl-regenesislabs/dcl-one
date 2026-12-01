import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, render, screen } from '@testing-library/react';
import { configureStore } from '@reduxjs/toolkit';
import { Provider } from 'react-redux';

import uiReducer, { setSceneRunIntent, stopScenePreview } from '../../../redux/ui';
import PreviewStatus, { CAMERA_TOAST_MS, CAMERA_TOAST_RUNS } from './PreviewStatus';
import styles from './PreviewStatus.module.css';

const mocks = vi.hoisted(() => {
  const runListeners = new Set<(running: boolean) => void>();
  const state = { running: false, mode: 'free' as 'avatar' | 'free', editing: true };
  const setMode = vi.fn((mode: 'avatar' | 'free') => {
    state.mode = mode;
  });
  const setEditingEnabled = vi.fn((enabled: boolean) => {
    state.editing = enabled;
  });
  return {
    state,
    setMode,
    setEditingEnabled,
    runListeners,
    renderer: {} as Record<string, unknown>,
  };
});

vi.mock('../../../hooks/sdk/useSdk', () => ({
  useSdk: () => ({ renderer: mocks.renderer }),
}));

const sceneRun = {
  isRunning: () => mocks.state.running,
  onRunChange: (cb: (running: boolean) => void) => {
    mocks.runListeners.add(cb);
    return () => mocks.runListeners.delete(cb);
  },
};
const editorCamera = {
  getMode: () => mocks.state.mode,
  setMode: mocks.setMode,
  onModeChange: () => () => {},
};

const interaction = {
  isEditingEnabled: () => mocks.state.editing,
  setEditingEnabled: mocks.setEditingEnabled,
  onEditingChange: () => () => {},
};

const TOAST = 'Camera following player · Shift+C for free camera';

let store: ReturnType<typeof createStore>;
const createStore = () => configureStore({ reducer: { ui: uiReducer } });

const outline = () => document.querySelector(`.${styles.outline}`);

const setEngineRunning = (running: boolean) => {
  mocks.state.running = running;
  for (const cb of mocks.runListeners) cb(running);
};

/** What the toolbar does for each control. */
const run = () =>
  act(() => {
    store.dispatch(setSceneRunIntent({ running: true }));
    setEngineRunning(true);
  });
const pause = () =>
  act(() => {
    store.dispatch(setSceneRunIntent({ running: false }));
    setEngineRunning(false);
  });
const stop = () =>
  act(() => {
    store.dispatch(stopScenePreview());
    setEngineRunning(false);
  });

const renderStatus = () =>
  render(
    <Provider store={store}>
      <PreviewStatus />
    </Provider>,
  );

describe('PreviewStatus', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    store = createStore();
    mocks.state.running = false;
    mocks.state.mode = 'free';
    mocks.state.editing = true;
    mocks.runListeners.clear();
    mocks.setMode.mockClear();
    mocks.setEditingEnabled.mockClear();
    mocks.renderer = { sceneRun, editorCamera, interaction };
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  describe('when the renderer cannot run the scene', () => {
    beforeEach(() => {
      mocks.renderer = {};
    });

    it('should render nothing', () => {
      const { container } = renderStatus();
      expect(container.innerHTML).toBe('');
    });
  });

  describe('when the preview is stopped', () => {
    beforeEach(() => {
      renderStatus();
    });

    it('should draw no outline', () => {
      expect(outline()).toBeNull();
    });
  });

  describe('when Run starts the preview', () => {
    beforeEach(() => {
      renderStatus();
      run();
    });

    it('should attach the camera to the player', () => {
      expect(mocks.setMode).toHaveBeenCalledWith('avatar');
    });

    it('should draw the running outline', () => {
      expect(outline()?.classList.contains(styles.running)).toBe(true);
    });

    it('should show the camera toast', () => {
      expect(screen.getByRole('status').textContent).toBe(TOAST);
    });

    it('should let viewport clicks reach the running scene', () => {
      expect(mocks.setEditingEnabled).toHaveBeenLastCalledWith(false);
    });

    it('should hide the toast after a few seconds', () => {
      act(() => {
        vi.advanceTimersByTime(CAMERA_TOAST_MS);
      });
      expect(screen.queryByRole('status')).toBeNull();
    });
  });

  describe('when the preview is paused', () => {
    beforeEach(() => {
      renderStatus();
      run();
      mocks.setMode.mockClear();
      pause();
    });

    it('should draw the paused outline', () => {
      expect(outline()?.classList.contains(styles.paused)).toBe(true);
    });

    it('should not change the camera', () => {
      expect(mocks.setMode).not.toHaveBeenCalled();
    });

    it('should turn viewport editing back on', () => {
      expect(mocks.setEditingEnabled).toHaveBeenLastCalledWith(true);
    });

    describe('and resumes', () => {
      beforeEach(() => {
        act(() => {
          mocks.state.mode = 'free';
        });
        run();
      });

      it('should keep the camera the user chose', () => {
        expect(mocks.setMode).not.toHaveBeenCalled();
      });
    });
  });

  describe('when Stop ends a preview that follows the player', () => {
    beforeEach(() => {
      renderStatus();
      run();
      mocks.setMode.mockClear();
      stop();
    });

    it('should return to the free camera', () => {
      expect(mocks.setMode).toHaveBeenCalledWith('free');
    });

    it('should turn viewport editing back on', () => {
      expect(mocks.state.editing).toBe(true);
    });

    it('should remove the outline', () => {
      expect(outline()).toBeNull();
    });
  });

  describe('when Stop ends a preview already on the free camera', () => {
    beforeEach(() => {
      renderStatus();
      run();
      mocks.state.mode = 'free';
      mocks.setMode.mockClear();
      stop();
    });

    it('should leave the camera as it is', () => {
      expect(mocks.setMode).not.toHaveBeenCalled();
    });
  });

  describe('when the preview has already run the toast limit this session', () => {
    beforeEach(() => {
      renderStatus();
      for (let i = 0; i < CAMERA_TOAST_RUNS; i++) {
        run();
        stop();
      }
      mocks.setMode.mockClear();
      run();
    });

    it('should still attach the camera to the player', () => {
      expect(mocks.setMode).toHaveBeenCalledWith('avatar');
    });

    it('should not show the toast', () => {
      expect(screen.queryByRole('status')).toBeNull();
    });
  });
});
