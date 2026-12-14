import { useEffect } from 'react';

import { useAppDispatch, useAppSelector } from '../redux/hooks';
import { selectInspectorPreferences } from '../redux/app';
import { setInspectorPreferences } from '../redux/data-layer';
import { useSdk } from './sdk/useSdk';

/**
 * Under Bevy autosave is always on: its toolbar has no control to turn it off. A
 * preference saved off is switched back on through the data layer's preferences
 * call, which every host has (under Bevy the host is the published inspector
 * inside sdk-commands, so its own default can't be changed from here). Babylon
 * keeps its Preferences toggle.
 *
 * The renderer is read from the SDK context, not `getSelectedRenderer()`: the
 * preferences load before the SDK context registers the renderer plugins, and
 * until then `getSelectedRenderer()` answers the default, Babylon. Asked then,
 * a scene saved with autosave off kept it off under Bevy and saved nothing.
 */
export function useAutosaveAlwaysOn(): void {
  const autosaveEnabled = useAppSelector(selectInspectorPreferences)?.autosaveEnabled;
  const rendererId = useSdk()?.currentRendererId;
  const dispatch = useAppDispatch();

  useEffect(() => {
    if (autosaveEnabled !== false || rendererId !== 'bevy') return;
    dispatch(setInspectorPreferences({ autosaveEnabled: true }));
  }, [autosaveEnabled, rendererId, dispatch]);
}
