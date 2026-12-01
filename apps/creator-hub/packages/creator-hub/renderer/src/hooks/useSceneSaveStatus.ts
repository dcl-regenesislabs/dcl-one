import { useCallback, useEffect, useRef, useState } from 'react';

import { editor } from '#preload';

/** `idle`: nothing to report, either before the first edit or when no write confirmed one. */
export type SceneSaveStatus = 'idle' | 'saving' | 'saved';

/** A save takes milliseconds; anything shorter than this reads as a flicker. */
export const MIN_SAVING_MS = 600;
/**
 * A write can land while a later edit is still on its way to the data layer. That edit then
 * gets its own write within the data layer's 100 ms throttle, so a write only counts as the
 * last one after this long without another.
 */
export const SAVE_QUIET_MS = 300;
/**
 * An edit that changed nothing writes nothing, and a write can fail. After this long without
 * a write the status goes back to idle: only a write that landed shows "saved".
 */
export const SAVE_EVENT_TIMEOUT_MS = 5000;

/**
 * The save status in the editor title bar. An edit reported by the inspector turns it to
 * "saving"; the project watcher seeing the data layer's write land on disk turns it to
 * "saved". The inspector reports edits only while autosave is on.
 */
export function useSceneSaveStatus(projectPath: string | undefined) {
  const [status, setStatus] = useState<SceneSaveStatus>('idle');
  const savingSince = useRef<number | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>();

  const settleIn = useCallback((next: SceneSaveStatus, delay: number) => {
    clearTimeout(timer.current);
    timer.current = setTimeout(() => {
      savingSince.current = null;
      setStatus(next);
    }, delay);
  }, []);

  const markEdited = useCallback(() => {
    savingSince.current ??= Date.now();
    setStatus('saving');
    settleIn('idle', SAVE_EVENT_TIMEOUT_MS);
  }, [settleIn]);

  useEffect(() => {
    savingSince.current = null;
    setStatus('idle');
    if (!projectPath) return;
    const unsubscribe = editor.onProjectSceneSaved(({ path }) => {
      if (path !== projectPath || savingSince.current === null) return;
      const shown = Date.now() - savingSince.current;
      settleIn('saved', Math.max(SAVE_QUIET_MS, MIN_SAVING_MS - shown));
    });
    return () => {
      unsubscribe();
      clearTimeout(timer.current);
    };
  }, [projectPath, settleIn]);

  return { status, markEdited };
}
