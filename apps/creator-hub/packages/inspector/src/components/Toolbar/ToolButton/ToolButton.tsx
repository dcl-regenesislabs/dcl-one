import React from 'react';
import { cx } from '../../../lib/utils/cx';

import { Tooltip } from '../../ui/Tooltip';

import './ToolButton.css';

export type ToolIcon =
  | 'undo'
  | 'redo'
  | 'free'
  | 'translation'
  | 'rotation'
  | 'scale'
  | 'snap'
  | 'snap-chevron'
  | 'audio-on'
  | 'audio-off'
  | 'edit'
  | 'menu'
  | 'preview-play'
  | 'preview-pause'
  | 'preview-stop'
  | 'preview-reload';

type Props = Omit<React.ButtonHTMLAttributes<HTMLButtonElement>, 'aria-label' | 'title'> & {
  /** The accessible name, also shown as the hover hint. */
  label: string;
  /** A Figma glyph drawn in the button's text colour. Omit to render children instead. */
  icon?: ToolIcon;
  /** Hides the hover hint, e.g. while the menu this button opens is showing. */
  hideHint?: boolean;
};

/** A 26px cell of the 3D viewport toolbar (Figma "toolbar-button"), with a hover hint. */
const ToolButton: React.FC<Props> = ({ label, icon, hideHint, className, children, ...rest }) => (
  <Tooltip
    label={label}
    side="bottom"
    gap={6}
    enterDelay={300}
    keepInViewport
    disabled={hideHint}
    className="ToolButtonHint"
    tipClassName="ToolButtonTip"
  >
    <button
      type="button"
      aria-label={label}
      className={cx('ToolButton', icon && `tool-icon tool-icon-${icon}`, className)}
      {...rest}
    >
      {children}
    </button>
  </Tooltip>
);

export default React.memo(ToolButton);
