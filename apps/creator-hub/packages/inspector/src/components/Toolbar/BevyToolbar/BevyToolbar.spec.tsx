import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';

import type * as AnalyticsModule from '../../../lib/logic/analytics';
import { Event } from '../../../lib/logic/analytics';
import { setSceneRunIntent, stopScenePreview } from '../../../redux/ui';
import BevyToolbar from './BevyToolbar';

const mocks = vi.hoisted(() => ({
  track: vi.fn(),
  dispatch: vi.fn(),
  canUndo: true,
  canRedo: true,
  previewStarted: false,
  autosaveEnabled: true,
  renderer: {} as Record<string, unknown>,
}));

vi.mock('../../../lib/logic/analytics', async importActual => ({
  ...(await importActual<typeof AnalyticsModule>()),
  analytics: { track: mocks.track },
}));

vi.mock('../../../redux/hooks', () => ({
  useAppDispatch: () => mocks.dispatch,
  useAppSelector: (selector: (state: unknown) => unknown) =>
    selector({
      app: { canSave: false, preferences: { autosaveEnabled: mocks.autosaveEnabled } },
      dataLayer: {
        undoRedoState: { canUndo: mocks.canUndo, canRedo: mocks.canRedo },
        sceneInfo: { content: '' },
      },
      ui: { scenePreviewStarted: mocks.previewStarted },
    }),
}));

vi.mock('../../../hooks/sdk/useSdk', () => ({
  useSdk: () => ({ renderer: mocks.renderer, operations: {}, engine: {} }),
}));

vi.mock('../../../hooks/sdk/useInspectorUIState', () => ({
  useInspectorUIState: () => [{}, vi.fn()],
}));

vi.mock('../BevyGizmos', () => ({ BevyGizmos: () => null }));

const pressCtrl = (key: string, options: { shiftKey?: boolean } = {}) =>
  fireEvent.keyDown(document, {
    key,
    keyCode: key.toUpperCase().charCodeAt(0),
    ctrlKey: true,
    ...options,
  });

describe('BevyToolbar undo and redo tracking', () => {
  beforeEach(() => {
    mocks.track.mockClear();
    mocks.dispatch.mockClear();
    mocks.canUndo = true;
    mocks.canRedo = true;
    mocks.previewStarted = false;
    mocks.renderer = {};
  });

  afterEach(cleanup);

  describe('when the undo button is clicked', () => {
    beforeEach(() => {
      render(<BevyToolbar />);
      fireEvent.click(screen.getByRole('button', { name: 'Undo' }));
    });

    it('should track an Undo from the toolbar', () => {
      expect(mocks.track).toHaveBeenCalledWith(Event.UNDO, { source: 'toolbar' });
    });
  });

  describe('when the redo button is clicked', () => {
    beforeEach(() => {
      render(<BevyToolbar />);
      fireEvent.click(screen.getByRole('button', { name: 'Redo' }));
    });

    it('should track a Redo from the toolbar', () => {
      expect(mocks.track).toHaveBeenCalledWith(Event.REDO, { source: 'toolbar' });
    });
  });

  describe('when the undo shortcut is pressed', () => {
    beforeEach(() => {
      render(<BevyToolbar />);
      pressCtrl('z');
    });

    it('should track one Undo from the shortcut', () => {
      expect(mocks.track).toHaveBeenCalledTimes(1);
      expect(mocks.track).toHaveBeenCalledWith(Event.UNDO, { source: 'shortcut' });
    });
  });

  describe('when the redo shortcut is pressed', () => {
    beforeEach(() => {
      render(<BevyToolbar />);
      pressCtrl('y');
    });

    it('should track one Redo from the shortcut', () => {
      expect(mocks.track).toHaveBeenCalledTimes(1);
      expect(mocks.track).toHaveBeenCalledWith(Event.REDO, { source: 'shortcut' });
    });
  });

  describe('when the undo shortcut is pressed with nothing to undo', () => {
    beforeEach(() => {
      mocks.canUndo = false;
      render(<BevyToolbar />);
      pressCtrl('z');
    });

    it('should still dispatch the undo', () => {
      expect(mocks.dispatch).toHaveBeenCalled();
    });

    it('should not track an Undo', () => {
      expect(mocks.track).not.toHaveBeenCalled();
    });
  });

  describe('when the save shortcut is pressed', () => {
    beforeEach(() => {
      render(<BevyToolbar />);
      pressCtrl('s');
    });

    it('should not dispatch anything, since autosave is always on', () => {
      expect(mocks.dispatch).not.toHaveBeenCalled();
    });
  });
});

const createSceneRun = (running: boolean) => ({
  isRunning: vi.fn(() => running),
  setRunning: vi.fn(),
  onRunChange: vi.fn(() => () => {}),
  reset: vi.fn(() => Promise.resolve()),
});

const createEditorCamera = (mode: 'avatar' | 'free') => ({
  getMode: vi.fn(() => mode),
  setMode: vi.fn(),
  onModeChange: vi.fn(() => () => {}),
});

const buttonNames = () =>
  Array.from(
    screen.getByRole('group', { name: 'Scene preview' }).querySelectorAll('button'),
    button => button.getAttribute('aria-label'),
  );

describe('BevyToolbar scene preview controls', () => {
  let sceneRun: ReturnType<typeof createSceneRun>;

  beforeEach(() => {
    mocks.dispatch.mockClear();
    mocks.previewStarted = false;
  });

  afterEach(cleanup);

  describe('when the renderer cannot run the scene', () => {
    beforeEach(() => {
      mocks.renderer = {};
      render(<BevyToolbar />);
    });

    it('should not show the preview controls', () => {
      expect(screen.queryByRole('group', { name: 'Scene preview' })).toBeNull();
    });
  });

  describe('when the preview is stopped', () => {
    beforeEach(() => {
      sceneRun = createSceneRun(false);
      mocks.renderer = { sceneRun };
      render(<BevyToolbar />);
    });

    it('should show Run and Reload', () => {
      expect(buttonNames()).toEqual(['Run scene', 'Reload scene']);
    });

    describe('and Run is clicked', () => {
      beforeEach(() => {
        fireEvent.click(screen.getByRole('button', { name: 'Run scene' }));
      });

      it('should record the intent to run', () => {
        expect(mocks.dispatch).toHaveBeenCalledWith(setSceneRunIntent({ running: true }));
      });

      it('should run the scene', () => {
        expect(sceneRun.setRunning).toHaveBeenCalledWith(true);
      });
    });

    describe('and Reload is clicked', () => {
      beforeEach(() => {
        fireEvent.click(screen.getByRole('button', { name: 'Reload scene' }));
      });

      it('should reset the scene to its initial state', () => {
        expect(sceneRun.reset).toHaveBeenCalled();
      });

      it('should not start the preview', () => {
        expect(mocks.dispatch).not.toHaveBeenCalled();
      });
    });
  });

  describe('when the preview is running', () => {
    beforeEach(() => {
      mocks.previewStarted = true;
      sceneRun = createSceneRun(true);
      mocks.renderer = { sceneRun };
      render(<BevyToolbar />);
    });

    it('should show Pause and Stop', () => {
      expect(buttonNames()).toEqual(['Pause scene', 'Stop scene']);
    });

    describe('and Pause is clicked', () => {
      beforeEach(() => {
        fireEvent.click(screen.getByRole('button', { name: 'Pause scene' }));
      });

      it('should freeze the scene where it is', () => {
        expect(sceneRun.setRunning).toHaveBeenCalledWith(false);
        expect(sceneRun.reset).not.toHaveBeenCalled();
      });
    });

    describe('and Stop is clicked', () => {
      beforeEach(() => {
        fireEvent.click(screen.getByRole('button', { name: 'Stop scene' }));
      });

      it('should stop the preview', () => {
        expect(mocks.dispatch).toHaveBeenCalledWith(stopScenePreview());
      });

      it('should reset the scene to its initial state', () => {
        expect(sceneRun.reset).toHaveBeenCalled();
      });
    });
  });

  describe('when the preview is paused', () => {
    beforeEach(() => {
      mocks.previewStarted = true;
      sceneRun = createSceneRun(false);
      mocks.renderer = { sceneRun };
      render(<BevyToolbar />);
    });

    it('should show Resume and Stop', () => {
      expect(buttonNames()).toEqual(['Resume scene', 'Stop scene']);
    });

    describe('and Resume is clicked', () => {
      beforeEach(() => {
        fireEvent.click(screen.getByRole('button', { name: 'Resume scene' }));
      });

      it('should run the scene from where it was', () => {
        expect(sceneRun.setRunning).toHaveBeenCalledWith(true);
        expect(sceneRun.reset).not.toHaveBeenCalled();
      });
    });
  });
});

describe('BevyToolbar viewport menu', () => {
  let editorCamera: ReturnType<typeof createEditorCamera>;

  afterEach(cleanup);

  describe('when the menu is opened under Bevy', () => {
    beforeEach(() => {
      mocks.dispatch.mockClear();
      mocks.renderer = { editorCamera: createEditorCamera('free') };
      render(<BevyToolbar />);
      fireEvent.click(screen.getByRole('button', { name: 'More options' }));
    });

    it('should not offer camera rotation inversion, which Bevy ignores', () => {
      expect(screen.queryByRole('menuitemcheckbox', { name: 'Invert camera rotation' })).toBeNull();
    });
  });

  describe('when the menu is opened with the free camera on', () => {
    beforeEach(() => {
      editorCamera = createEditorCamera('free');
      mocks.renderer = { editorCamera };
      render(<BevyToolbar />);
      fireEvent.click(screen.getByRole('button', { name: 'More options' }));
    });

    it('should check Free camera', () => {
      expect(
        screen.getByRole('menuitemradio', { name: 'Free camera' }).getAttribute('aria-checked'),
      ).toBe('true');
      expect(
        screen.getByRole('menuitemradio', { name: 'Follow player' }).getAttribute('aria-checked'),
      ).toBe('false');
    });

    describe('and Follow player is chosen', () => {
      beforeEach(() => {
        fireEvent.click(screen.getByRole('menuitemradio', { name: 'Follow player' }));
      });

      it('should attach the camera to the player', () => {
        expect(editorCamera.setMode).toHaveBeenCalledWith('avatar');
      });

      it('should close the menu', () => {
        expect(screen.queryByRole('menu')).toBeNull();
      });
    });
  });

  describe('when Shift+C is pressed with the player camera on', () => {
    beforeEach(() => {
      editorCamera = createEditorCamera('avatar');
      mocks.renderer = { editorCamera };
      render(<BevyToolbar />);
      fireEvent.keyDown(document, { key: 'C', code: 'KeyC', keyCode: 67, shiftKey: true });
    });

    it('should switch to the free camera', () => {
      expect(editorCamera.setMode).toHaveBeenCalledWith('free');
    });
  });
});

describe('BevyToolbar buttons', () => {
  beforeEach(() => {
    mocks.autosaveEnabled = true;
  });

  afterEach(cleanup);

  describe('when the renderer can interact with the running scene', () => {
    beforeEach(() => {
      mocks.renderer = {
        interaction: {
          isEditingEnabled: () => true,
          setEditingEnabled: vi.fn(),
          onEditingChange: () => () => {},
        },
      };
      render(<BevyToolbar />);
    });

    it('should not show an Interact toggle', () => {
      expect(screen.queryByRole('button', { name: /interact/i })).toBeNull();
    });
  });

  describe('when the scene sound is off', () => {
    let audio: { isMuted: () => boolean; setMuted: ReturnType<typeof vi.fn> };

    beforeEach(() => {
      audio = { isMuted: () => true, setMuted: vi.fn() };
      mocks.renderer = { audio: { ...audio, onMuteChange: () => () => {} } };
      render(<BevyToolbar />);
    });

    it('should offer to turn it on', () => {
      fireEvent.click(screen.getByRole('button', { name: 'Turn scene sound on' }));
      expect(audio.setMuted).toHaveBeenCalledWith(false);
    });
  });

  describe('when autosave was turned off by an earlier version', () => {
    beforeEach(() => {
      mocks.autosaveEnabled = false;
      mocks.renderer = {};
      render(<BevyToolbar />);
    });

    it('should show no save button', () => {
      expect(screen.queryByRole('button', { name: /save/i })).toBeNull();
    });
  });
});
