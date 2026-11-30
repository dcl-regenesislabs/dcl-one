import React from 'react';

import type { ScenePreviewState } from '../../../hooks/useScenePreview';
import { ToolButton } from '../ToolButton';
import type { ToolIcon } from '../ToolButton';

interface Props {
  state: ScenePreviewState;
  onRun: () => void;
  onPause: () => void;
  onStop: () => void;
  onReload: () => void;
}

interface Control {
  icon: ToolIcon;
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
      ? { icon: 'preview-pause', label: 'Pause scene', onClick: onPause }
      : state === 'paused'
        ? { icon: 'preview-play', label: 'Resume scene', onClick: onRun }
        : { icon: 'preview-play', label: 'Run scene', onClick: onRun };
  const secondary: Control =
    state === 'stopped'
      ? { icon: 'preview-reload', label: 'Reload scene', onClick: onReload }
      : { icon: 'preview-stop', label: 'Stop scene', onClick: onStop };

  return (
    <div
      className="PreviewControls"
      role="group"
      aria-label="Scene preview"
    >
      {[primary, secondary].map((control, slot) => (
        <div
          key={slot}
          className="ToolFrame"
        >
          <ToolButton
            icon={control.icon}
            label={control.label}
            onClick={control.onClick}
          />
        </div>
      ))}
    </div>
  );
};

export default React.memo(PreviewControls);
