import { useEffect } from 'react';

import { useAppDispatch, useAppSelector } from '../redux/hooks';
import { selectInspectorPreferences } from '../redux/app';
import { setInspectorPreferences } from '../redux/data-layer';
import { getSelectedRenderer } from '../lib/renderer/controller';

/**
 * Under Bevy autosave is always on: its toolbar has no control to turn it off. A
 * preference saved off is switched back on through the data layer's preferences
 * call, which every host has (under Bevy the host is the published inspector
 * inside sdk-commands, so its own default can't be changed from here). Babylon
 * keeps its Preferences toggle.
 */
export function useAutosaveAlwaysOn(): void {
  const autosaveEnabled = useAppSelector(selectInspectorPreferences)?.autosaveEnabled;
  const dispatch = useAppDispatch();

  useEffect(() => {
    if (autosaveEnabled !== false || getSelectedRenderer() !== 'bevy') return;
    dispatch(setInspectorPreferences({ autosaveEnabled: true }));
  }, [autosaveEnabled, dispatch]);
}
