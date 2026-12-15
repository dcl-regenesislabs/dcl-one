import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { SceneBuildEvent } from '../../logic/scene-build-events';
import {
  createBuildReloadBridge,
  isEditorOutput,
  isOutsideSceneCode,
  type BuildReloadBridge,
} from './build-reload-bridge';

const COMPOSITE = 'assets/scene/main.composite';
const ENTITY_NAMES = 'assets/scene/entity-names.ts';
const CODE = 'src/index.ts';
const UI_ROOT = 'src/ui/root.tsx';
const QUIET_MS = 300;
const BUILD_WAIT_MS = 5000;

describe('isEditorOutput', () => {
  it('should recognise the autosave outputs in any slash style', () => {
    expect(isEditorOutput(COMPOSITE)).toBe(true);
    expect(isEditorOutput('assets\\scene\\entity-names.ts')).toBe(true);
    expect(isEditorOutput('./assets/scene/main.composite')).toBe(true);
  });

  it('should not claim source files or nested look-alikes', () => {
    expect(isEditorOutput(CODE)).toBe(false);
    expect(isEditorOutput('vendor/assets/scene/main.composite')).toBe(false);
  });
});

describe('isOutsideSceneCode', () => {
  it('should recognise files under a tool folder in any slash style', () => {
    expect(isOutsideSceneCode('.agents/skills/promote-scene/scripts/video/src/Root.tsx')).toBe(
      true,
    );
    expect(isOutsideSceneCode('.claude\\skills\\a\\index.ts')).toBe(true);
    expect(isOutsideSceneCode('./.git/HEAD')).toBe(true);
    expect(isOutsideSceneCode('.editor/thumbnail.png')).toBe(true);
  });

  it('should not claim scene code, including code under other dot-folders', () => {
    expect(isOutsideSceneCode(CODE)).toBe(false);
    expect(isOutsideSceneCode(UI_ROOT)).toBe(false);
    expect(isOutsideSceneCode('./src/.generated/types.ts')).toBe(false);
  });

  it('should not judge an absolute path, which may pass through a hidden folder above the scene', () => {
    expect(isOutsideSceneCode('/Users/someone/.decentraland/scene/src/index.ts')).toBe(false);
    expect(isOutsideSceneCode('C:\\Users\\someone\\.scenes\\scene\\src\\index.ts')).toBe(false);
  });
});

describe('createBuildReloadBridge', () => {
  let listener: ((event: SceneBuildEvent) => void) | null;
  let unsubscribe: ReturnType<typeof vi.fn>;
  let reload: ReturnType<typeof vi.fn>;
  let ownWrites: Set<string>;
  let running: boolean;
  let bridge: BuildReloadBridge;

  const emit = (event: SceneBuildEvent) => listener?.(event);
  const cycle = (...files: string[]) => {
    for (const file of files) emit({ kind: 'rebuild', file });
    emit({ kind: 'bundle-saved' });
  };

  beforeEach(() => {
    vi.useFakeTimers();
    listener = null;
    unsubscribe = vi.fn();
    reload = vi.fn();
    ownWrites = new Set();
    running = true;
    bridge = createBuildReloadBridge({
      subscribe: cb => {
        listener = cb;
        return unsubscribe;
      },
      isOwnWrite: file => ownWrites.has(file),
      reload,
      isRunning: () => running,
      quietMs: QUIET_MS,
    });
  });

  afterEach(() => {
    bridge.disconnect();
    vi.useRealTimers();
  });

  describe('when a rebuild was triggered only by the editor’s own autosave', () => {
    it('should not reload', () => {
      cycle(COMPOSITE, ENTITY_NAMES);
      vi.advanceTimersByTime(QUIET_MS * 10);

      expect(reload).not.toHaveBeenCalled();
    });
  });

  describe('when a rebuild was triggered by a source file', () => {
    it('should reload once the bundle has landed and the cycles go quiet, naming the file', () => {
      cycle(CODE);

      expect(reload).not.toHaveBeenCalled();
      vi.advanceTimersByTime(QUIET_MS);
      expect(reload).toHaveBeenCalledTimes(1);
      expect(reload).toHaveBeenCalledWith(`source changed: ${CODE}`);
    });

    it('should reload even when an autosave shares the cycle', () => {
      cycle(COMPOSITE, CODE);
      vi.advanceTimersByTime(QUIET_MS);

      expect(reload).toHaveBeenCalledTimes(1);
    });

    it('should wait for the next bundle when a new cycle starts before the reload fires', () => {
      cycle(CODE);
      vi.advanceTimersByTime(QUIET_MS - 1);
      cycle(COMPOSITE);

      vi.advanceTimersByTime(QUIET_MS - 1);
      expect(reload).not.toHaveBeenCalled();
      vi.advanceTimersByTime(1);
      expect(reload).toHaveBeenCalledTimes(1);
    });
  });

  describe('when a rebuild was queued behind the bundle that just landed', () => {
    // The bundler serialises overlapping rebuilds: the second cycle's trigger line is
    // printed while the first is still building, so the first bundle-saved takes it,
    // and the second bundle-saved arrives with no trigger of its own.
    it('should reload again for a Script edit whose bundle was the queued one', () => {
      emit({ kind: 'rebuild', file: COMPOSITE }); // cycle A: a Transform autosave
      bridge.noteScriptEdit();
      emit({ kind: 'rebuild', file: COMPOSITE }); // cycle B: the Script autosave, queued
      emit({ kind: 'bundle-saved' }); // A lands — does not embed B
      vi.advanceTimersByTime(QUIET_MS);
      expect(reload).toHaveBeenCalledTimes(1);

      emit({ kind: 'bundle-saved' }); // B lands, no trigger left for it
      vi.advanceTimersByTime(QUIET_MS);
      expect(reload).toHaveBeenCalledTimes(2);
    });

    it('should coalesce when the queued bundle lands inside the quiet window', () => {
      cycle(CODE);
      vi.advanceTimersByTime(QUIET_MS - 1);
      emit({ kind: 'bundle-saved' });
      vi.advanceTimersByTime(QUIET_MS);

      expect(reload).toHaveBeenCalledTimes(1);
    });

    it('should stay quiet when the previous bundle decided nothing', () => {
      cycle(COMPOSITE);
      emit({ kind: 'bundle-saved' });
      vi.advanceTimersByTime(QUIET_MS * 10);

      expect(reload).not.toHaveBeenCalled();
    });

    it('should leave a deferred reload to Play, which loads the newest bundle anyway', () => {
      running = false;
      bridge.noteScriptEdit();
      cycle(COMPOSITE);
      emit({ kind: 'bundle-saved' });
      vi.advanceTimersByTime(QUIET_MS * 10);

      expect(reload).not.toHaveBeenCalled();
      expect(bridge.takeDeferredReload()).toBe(true);
      expect(bridge.takeDeferredReload()).toBe(false);
    });
  });

  describe('when a rebuild was triggered only by files under a tool folder', () => {
    it('should not reload', () => {
      cycle('.agents/skills/a/index.ts', '.claude/skills/a/index.ts');
      vi.advanceTimersByTime(QUIET_MS * 2);
      expect(reload).not.toHaveBeenCalled();
    });
  });

  describe('when the inspector itself wrote the source file', () => {
    it('should treat the rebuild like an autosave and not reload', () => {
      ownWrites.add(UI_ROOT);
      cycle(UI_ROOT);
      vi.advanceTimersByTime(QUIET_MS * 10);

      expect(reload).not.toHaveBeenCalled();
    });
  });

  describe('when a Script component was edited', () => {
    it('should reload on the bundle that embeds it, although only autosave files triggered it', () => {
      bridge.noteScriptEdit();
      cycle(COMPOSITE);
      vi.advanceTimersByTime(QUIET_MS);

      expect(reload).toHaveBeenCalledTimes(1);
      expect(reload).toHaveBeenCalledWith('Script component edited');
    });

    it('should reload just once for the edit', () => {
      bridge.noteScriptEdit();
      cycle(COMPOSITE);
      vi.advanceTimersByTime(QUIET_MS);
      cycle(COMPOSITE);
      vi.advanceTimersByTime(QUIET_MS);

      expect(reload).toHaveBeenCalledTimes(1);
    });
  });

  describe('when a Script component was edited while the scene is frozen', () => {
    beforeEach(() => {
      running = false;
      bridge.noteScriptEdit();
      cycle(COMPOSITE);
      vi.advanceTimersByTime(QUIET_MS * 10);
    });

    it('should not reload, and hand the reload to Play exactly once', () => {
      expect(reload).not.toHaveBeenCalled();
      expect(bridge.takeDeferredReload()).toBe(true);
      expect(bridge.takeDeferredReload()).toBe(false);
    });

    it('should let a later code change reload immediately and cover the deferred one', () => {
      cycle(CODE);
      vi.advanceTimersByTime(QUIET_MS);

      expect(reload).toHaveBeenCalledTimes(1);
      expect(bridge.takeDeferredReload()).toBe(false);
    });
  });

  describe('when a source file changes while the scene is frozen', () => {
    it('should still reload immediately', () => {
      running = false;
      cycle(CODE);
      vi.advanceTimersByTime(QUIET_MS);

      expect(reload).toHaveBeenCalledTimes(1);
      expect(bridge.takeDeferredReload()).toBe(false);
    });
  });

  describe('when nothing is pending', () => {
    it('should report no deferred reload', () => {
      expect(bridge.takeDeferredReload()).toBe(false);
    });
  });

  describe('when the initial build finishes with no trigger', () => {
    it('should not reload', () => {
      emit({ kind: 'bundle-saved' });
      vi.advanceTimersByTime(QUIET_MS * 10);

      expect(reload).not.toHaveBeenCalled();
    });
  });

  describe('when a reload is requested', () => {
    describe('and no rebuild is under way', () => {
      it('should reload once the quiet window passes, even while frozen', () => {
        running = false;
        bridge.requestReload('restored');
        vi.advanceTimersByTime(QUIET_MS);

        expect(reload).toHaveBeenCalledTimes(1);
        expect(reload).toHaveBeenCalledWith('restored');
      });

      it('should reload on the bundle of a rebuild that starts within the quiet window', () => {
        bridge.requestReload('restored');
        emit({ kind: 'rebuild', file: COMPOSITE });
        vi.advanceTimersByTime(QUIET_MS * 10);
        expect(reload).not.toHaveBeenCalled();

        emit({ kind: 'bundle-saved' });
        vi.advanceTimersByTime(QUIET_MS);
        expect(reload).toHaveBeenCalledTimes(1);
      });
    });

    describe('and a rebuild is under way', () => {
      it("should wait for that rebuild's bundle and reload once", () => {
        emit({ kind: 'rebuild', file: COMPOSITE });
        bridge.requestReload('restored');
        bridge.requestReload('restored again');
        vi.advanceTimersByTime(QUIET_MS * 10);
        expect(reload).not.toHaveBeenCalled();

        emit({ kind: 'bundle-saved' });
        vi.advanceTimersByTime(QUIET_MS);
        expect(reload).toHaveBeenCalledTimes(1);
        expect(reload).toHaveBeenCalledWith('restored');
      });
    });

    describe('and a reload is already scheduled', () => {
      it('should reload once', () => {
        cycle(CODE);
        bridge.requestReload('restored');
        vi.advanceTimersByTime(QUIET_MS * 10);

        expect(reload).toHaveBeenCalledTimes(1);
      });
    });

    describe('and the rebuild under way fails', () => {
      // sdk-commands prints no "Bundle saved" line for a failed build.
      it('should stop waiting and reload the last bundle built', () => {
        emit({ kind: 'rebuild', file: COMPOSITE });
        bridge.requestReload('restored');
        vi.advanceTimersByTime(BUILD_WAIT_MS - 1);
        expect(reload).not.toHaveBeenCalled();

        vi.advanceTimersByTime(1 + QUIET_MS);
        expect(reload).toHaveBeenCalledTimes(1);
        expect(reload).toHaveBeenCalledWith('restored');
      });
    });

    describe('and a bundle queued behind the reload lands with no trigger of its own', () => {
      it('should not reload again', () => {
        cycle(COMPOSITE);
        bridge.requestReload('restored');
        vi.advanceTimersByTime(QUIET_MS);
        expect(reload).toHaveBeenCalledTimes(1);

        emit({ kind: 'bundle-saved' });
        vi.advanceTimersByTime(QUIET_MS * 10);
        expect(reload).toHaveBeenCalledTimes(1);
      });

      it('should not reload again after waiting for a rebuild that started in the quiet window', () => {
        bridge.requestReload('restored');
        cycle(COMPOSITE);
        vi.advanceTimersByTime(QUIET_MS);
        expect(reload).toHaveBeenCalledTimes(1);

        emit({ kind: 'bundle-saved' });
        vi.advanceTimersByTime(QUIET_MS * 10);
        expect(reload).toHaveBeenCalledTimes(1);
      });
    });

    describe('and the rebuild under way holds a Script edit while frozen', () => {
      it('should reload on its bundle instead of waiting for Play', () => {
        running = false;
        bridge.noteScriptEdit();
        emit({ kind: 'rebuild', file: COMPOSITE });
        bridge.requestReload('restored');
        emit({ kind: 'bundle-saved' });
        vi.advanceTimersByTime(QUIET_MS);

        expect(reload).toHaveBeenCalledTimes(1);
        expect(bridge.takeDeferredReload()).toBe(false);
      });
    });
  });

  describe('when disconnected', () => {
    it('should unsubscribe and cancel a pending reload', () => {
      cycle(CODE);
      bridge.disconnect();
      vi.advanceTimersByTime(QUIET_MS * 10);

      expect(unsubscribe).toHaveBeenCalled();
      expect(reload).not.toHaveBeenCalled();
    });
  });
});
