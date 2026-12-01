import React from 'react';
import { EditorPause, EditorPlay, EditorStop, GeneralReload } from '@dcl/one-ui';

import type { ScenePreviewState } from '../../../hooks/useScenePreview';
import { ToolButton, ToolFrame } from '../ToolButton';

import styles from './PreviewControls.module.css';

interface Props {
  state: ScenePreviewState;
  onRun: () => void;
  onPause: () => void;
  onStop: () => void;
  onReload: () => void;
}

interface Control {
  icon: React.ReactNode;
  label: string;
  onClick: () => void;
}

/**
 * Run / Pause / Stop for the 3D preview: [Run][Reload] while stopped, [Pause][Stop]
 * while running and [Resume][Stop] while paused. Each slot stays one element, so
 * keyboard focus stays on the button the user just pressed.
 */
const PreviewControls: React.FC<Props> = ({ state, onRun, onPause, onStop, onReload }) => {
  const primary: Control =
    state === 'running'
      ? { icon: <EditorPause size={24} />, label: 'Pause scene', onClick: onPause }
      : {
          icon: <EditorPlay size={24} />,
          label: state === 'paused' ? 'Resume scene' : 'Run scene',
          onClick: onRun,
        };
  const secondary: Control =
    state === 'stopped'
      ? { icon: <GeneralReload size={14} />, label: 'Reload scene', onClick: onReload }
      : { icon: <EditorStop size={24} />, label: 'Stop scene', onClick: onStop };

  return (
    <div
      className={styles.root}
      role="group"
      aria-label="Scene preview"
    >
      {[primary, secondary].map((control, slot) => (
        <ToolFrame key={slot}>
          <ToolButton
            label={control.label}
            onClick={control.onClick}
          >
            {control.icon}
          </ToolButton>
        </ToolFrame>
      ))}
    </div>
  );
};

export default React.memo(PreviewControls);
