import { useCallback, useEffect, useState } from 'react';
import { EditorAudioOff, EditorAudioOn, EditorEdit, EditorRedo, EditorUndo } from '@dcl/one-ui';

import { cx } from '../../../lib/utils/cx';
import { withSdk } from '../../../hoc/withSdk';
import {
  undo,
  redo,
  selectCanRedo,
  selectCanUndo,
  selectSceneInfo,
} from '../../../redux/data-layer';
import { setSceneRunIntent, stopScenePreview } from '../../../redux/ui';
import { useInspectorUIState } from '../../../hooks/sdk/useInspectorUIState';
import { useScenePreview } from '../../../hooks/useScenePreview';
import { useAppSelector, useAppDispatch } from '../../../redux/hooks';
import { analytics, Event, type HistorySource } from '../../../lib/logic/analytics';
import {
  REDO,
  REDO_2,
  REDO_ALT,
  REDO_ALT_2,
  TOGGLE_FREE_CAMERA,
  UNDO,
  UNDO_ALT,
  useHotkey,
} from '../../../hooks/useHotkey';
import type { EditorCameraMode } from '../../../lib/renderer/types';
import { BevyGizmos } from '../BevyGizmos';
import { PreviewControls } from '../PreviewControls';
import { ToolButton, ToolFrame, ToolGroup } from '../ToolButton';
import { ViewportMenu } from '../ViewportMenu';
import type { ViewportMenuOption } from '../ViewportMenu';

import styles from './BevyToolbar.module.css';

/**
 * The viewport toolbar under Bevy, around the Run preview. Autosave is always on
 * (`useAutosaveAlwaysOn`), so there is no Save button and no save shortcut.
 */
const BevyToolbar = withSdk(({ sdk }) => {
  const canUndo = useAppSelector(selectCanUndo);
  const canRedo = useAppSelector(selectCanRedo);
  const sceneInfoContent = useAppSelector(selectSceneInfo).content;
  const dispatch = useAppDispatch();
  const [uiState, updateUIState] = useInspectorUIState();

  const showSceneInfoButton = !!sceneInfoContent;
  const isSceneInfoPanelOpen = !!uiState?.sceneInfoPanelVisible;

  // Editor camera — only for renderers whose native camera isn't already a free
  // editor camera (Bevy exposes `editorCamera`; Babylon omits it). Tracks the mode
  // so the viewport menu shows the current choice, also when Run, Stop or Shift+C
  // change it.
  const editorCamera = sdk.renderer.editorCamera;
  const [cameraMode, setCameraMode] = useState<EditorCameraMode>(
    editorCamera?.getMode() ?? 'avatar',
  );
  useEffect(() => {
    if (!editorCamera) return;
    setCameraMode(editorCamera.getMode());
    return editorCamera.onModeChange(setCameraMode);
  }, [editorCamera]);
  const handleToggleFreeCamera = useCallback(() => {
    if (!editorCamera) return;
    editorCamera.setMode(editorCamera.getMode() === 'free' ? 'avatar' : 'free');
  }, [editorCamera]);
  useHotkey([TOGGLE_FREE_CAMERA], handleToggleFreeCamera);
  const handleSetCameraMode = useCallback(
    (mode: EditorCameraMode) => {
      if (!editorCamera || editorCamera.getMode() === mode) return;
      editorCamera.setMode(mode);
    },
    [editorCamera],
  );

  // Run / Pause / Stop — only for renderers that execute the scene's SDK7 code
  // (Bevy exposes `sceneRun`; Babylon omits it). The editor default is stopped
  // (frozen at its initial state). The camera and the viewport outline follow the
  // preview state in `Renderer/PreviewStatus`.
  const sceneRun = sdk.renderer.sceneRun;
  const previewState = useScenePreview();
  const handleRunScene = useCallback(() => {
    if (!sceneRun) return;
    dispatch(setSceneRunIntent({ running: true }));
    sceneRun.setRunning(true);
  }, [dispatch, sceneRun]);
  const handlePauseScene = useCallback(() => {
    if (!sceneRun) return;
    dispatch(setSceneRunIntent({ running: false }));
    sceneRun.setRunning(false);
  }, [dispatch, sceneRun]);
  const handleStopScene = useCallback(() => {
    dispatch(stopScenePreview());
    void sceneRun?.reset();
  }, [dispatch, sceneRun]);
  const handleReloadScene = useCallback(() => {
    void sceneRun?.reset();
  }, [sceneRun]);

  // "Mute" toggle — only for renderers that play the scene's audio (Bevy exposes
  // `audio`; Babylon omits it). Silences a looping sound while editing (#1569).
  const audio = sdk.renderer.audio;
  const [muted, setMuted] = useState<boolean>(audio?.isMuted() ?? false);
  useEffect(() => {
    if (!audio) return;
    setMuted(audio.isMuted());
    return audio.onMuteChange(setMuted);
  }, [audio]);
  const handleToggleMute = useCallback(() => {
    if (!audio) return;
    audio.setMuted(!audio.isMuted());
  }, [audio]);

  const undoFrom = useCallback(
    (source: HistorySource) => {
      if (canUndo) analytics.track(Event.UNDO, { source });
      dispatch(undo());
    },
    [canUndo, dispatch],
  );
  const redoFrom = useCallback(
    (source: HistorySource) => {
      if (canRedo) analytics.track(Event.REDO, { source });
      dispatch(redo());
    },
    [canRedo, dispatch],
  );
  const handleUndoClick = useCallback(() => undoFrom('toolbar'), [undoFrom]);
  const handleRedoClick = useCallback(() => redoFrom('toolbar'), [redoFrom]);
  const handleUndoShortcut = useCallback(() => undoFrom('shortcut'), [undoFrom]);
  const handleRedoShortcut = useCallback(() => redoFrom('shortcut'), [redoFrom]);
  const handleToggleSceneInfo = useCallback(() => {
    updateUIState({ sceneInfoPanelVisible: !isSceneInfoPanelOpen });
  }, [isSceneInfoPanelOpen, updateUIState]);
  useHotkey([UNDO, UNDO_ALT], handleUndoShortcut);
  useHotkey([REDO, REDO_2, REDO_ALT, REDO_ALT_2], handleRedoShortcut);

  const handleEditScene = useCallback(async () => {
    sdk.operations.updateSelectedEntity(sdk.engine.RootEntity, false);
    await sdk.operations.dispatch();
  }, [sdk]);

  // The ⋮ menu holds the camera choice and what the Scene Info button did.
  const menuOptions: ViewportMenuOption[] = [];
  if (showSceneInfoButton) {
    menuOptions.push({
      label: 'Scene info',
      checked: isSceneInfoPanelOpen,
      onToggle: handleToggleSceneInfo,
    });
  }

  return (
    <div
      className={cx('Toolbar', styles.root)}
      role="toolbar"
      aria-label="Viewport"
    >
      <div className={styles.left}>
        <ToolGroup>
          <ToolButton
            label="Undo"
            disabled={!canUndo}
            onClick={handleUndoClick}
          >
            <EditorUndo size={24} />
          </ToolButton>
          <ToolButton
            label="Redo"
            disabled={!canRedo}
            onClick={handleRedoClick}
          >
            <EditorRedo size={24} />
          </ToolButton>
        </ToolGroup>
        <BevyGizmos />
        {audio && (
          <ToolFrame>
            <ToolButton
              label={muted ? 'Turn scene sound on' : 'Turn scene sound off'}
              onClick={handleToggleMute}
            >
              {muted ? <EditorAudioOff size={24} /> : <EditorAudioOn size={24} />}
            </ToolButton>
          </ToolFrame>
        )}
      </div>
      {previewState && (
        <PreviewControls
          state={previewState}
          onRun={handleRunScene}
          onPause={handlePauseScene}
          onStop={handleStopScene}
          onReload={handleReloadScene}
        />
      )}
      <div className={styles.right}>
        <ToolGroup>
          <ToolButton
            label="Edit scene settings"
            onClick={handleEditScene}
          >
            <EditorEdit size={24} />
          </ToolButton>
        </ToolGroup>
        <div
          className={styles.divider}
          role="separator"
          aria-orientation="vertical"
        />
        <ViewportMenu
          camera={editorCamera ? { mode: cameraMode, onSelect: handleSetCameraMode } : undefined}
          options={menuOptions}
        />
      </div>
    </div>
  );
});

export default BevyToolbar;
