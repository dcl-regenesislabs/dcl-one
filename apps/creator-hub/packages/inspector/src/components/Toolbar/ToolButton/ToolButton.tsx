import React from 'react';
import { cx } from '../../../lib/utils/cx';

import { Tooltip } from '../../ui/Tooltip';

import styles from './ToolButton.module.css';

type Props = Omit<React.ButtonHTMLAttributes<HTMLButtonElement>, 'aria-label' | 'title'> & {
  /** The accessible name, also shown as the hover hint. */
  label: string;
  /** Hides the hover hint, e.g. while the menu this button opens is showing. */
  hideHint?: boolean;
};

/**
 * A 26px cell of the Bevy viewport toolbar (Figma "toolbar-button"), with a hover
 * hint, the Figma tooltip light-regular-sm. Its child is the glyph, drawn in the
 * button's text colour.
 */
const ToolButton: React.FC<Props> = ({ label, hideHint, className, children, ...rest }) => (
  <Tooltip
    label={label}
    side="bottom"
    gap={6}
    enterDelay={300}
    keepInViewport
    disabled={hideHint}
    surface="dark-bold"
    tipClassName={styles.hint}
  >
    <button
      type="button"
      aria-label={label}
      className={cx(styles.button, className)}
      {...rest}
    >
      {children}
    </button>
  </Tooltip>
);

type FrameProps = React.HTMLAttributes<HTMLDivElement>;

/** Joined cells in one frame, 1px apart (undo/redo, the gizmo tools). */
export const ToolGroup: React.FC<FrameProps> = ({ className, ...rest }) => (
  <div
    className={cx(styles.group, className)}
    {...rest}
  />
);

/** A single framed cell (Mute, each run control). */
export const ToolFrame: React.FC<FrameProps> = ({ className, ...rest }) => (
  <div
    className={cx(styles.frame, className)}
    {...rest}
  />
);

export default React.memo(ToolButton);
