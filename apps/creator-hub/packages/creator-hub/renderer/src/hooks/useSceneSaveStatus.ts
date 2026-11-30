import { useCallback, useEffect, useRef, useState } from 'react';

import { editor } from '#preload';

export type SceneSaveStatus = 'saving' | 'saved';

/** A save takes milliseconds; anything shorter than this reads as a flicker. */
export const MIN_SAVING_MS = 600;
/**
 * An edit that changed nothing writes nothing, so no save event follows it. After this long
 * without one, the scene on disk is taken to match the editor again.
 */
export const SAVE_EVENT_TIMEOUT_MS = 5000;

/**
 * The save status in the editor title bar. An edit reported by the inspector turns it to
 * "saving"; the project watcher seeing the data layer's write land on disk turns it back to
 * "saved". Autosave is always on, so there is no unsaved state.
 */
export function useSceneSaveStatus(projectPath: string | undefined) {
  const [status, setStatus] = useState<SceneSaveStatus>('saved');
  const savingSince = useRef<number | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>();

  const settleIn = useCallback((delay: number) => {
    clearTimeout(timer.current);
    timer.current = setTimeout(() => {
      savingSince.current = null;
      setStatus('saved');
    }, delay);
  }, []);

  const markEdited = useCallback(() => {
    savingSince.current ??= Date.now();
    setStatus('saving');
    settleIn(SAVE_EVENT_TIMEOUT_MS);
  }, [settleIn]);

  useEffect(() => {
    savingSince.current = null;
    setStatus('saved');
    if (!projectPath) return;
    const unsubscribe = editor.onProjectSceneSaved(({ path }) => {
      if (path !== projectPath || savingSince.current === null) return;
      settleIn(Math.max(0, MIN_SAVING_MS - (Date.now() - savingSince.current)));
    });
    return () => {
      unsubscribe();
      clearTimeout(timer.current);
    };
  }, [projectPath, settleIn]);

  return { status, markEdited };
}
