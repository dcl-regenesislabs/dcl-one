import { useEffect, useState } from 'react';

import { useAppSelector } from '../redux/hooks';
import { isScenePreviewStarted } from '../redux/ui';
import { useSdk } from './sdk/useSdk';

export type ScenePreviewState = 'stopped' | 'running' | 'paused';

/**
 * The 3D preview's state, for renderers that run the scene (Bevy). Running comes
 * from the renderer itself, so a scene that freezes on its own (a runtime error,
 * the 2D mode) reads as paused while it has been started and not stopped.
 * Null when the renderer can't run the scene.
 */
export function useScenePreview(): ScenePreviewState | null {
  const sceneRun = useSdk()?.renderer.sceneRun;
  const started = useAppSelector(isScenePreviewStarted);
  const [running, setRunning] = useState<boolean>(sceneRun?.isRunning() ?? false);

  useEffect(() => {
    if (!sceneRun) return;
    setRunning(sceneRun.isRunning());
    return sceneRun.onRunChange(setRunning);
  }, [sceneRun]);

  if (!sceneRun) return null;
  if (running) return 'running';
  return started ? 'paused' : 'stopped';
}
