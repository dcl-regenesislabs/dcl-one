import { useEffect } from 'react';

import { useAppDispatch, useAppSelector } from '../redux/hooks';
import { selectInspectorPreferences } from '../redux/app';
import { setInspectorPreferences } from '../redux/data-layer';

/**
 * Autosave is always on: the editor has no control to turn it off. A preference
 * saved off by an earlier version is switched back on through the data layer's
 * preferences call, which every host has (under Bevy the host is the published
 * inspector inside sdk-commands, so its own default can't be changed from here).
 */
export function useAutosaveAlwaysOn(): void {
  const autosaveEnabled = useAppSelector(selectInspectorPreferences)?.autosaveEnabled;
  const dispatch = useAppDispatch();

  useEffect(() => {
    if (autosaveEnabled === false) dispatch(setInspectorPreferences({ autosaveEnabled: true }));
  }, [autosaveEnabled, dispatch]);
}
