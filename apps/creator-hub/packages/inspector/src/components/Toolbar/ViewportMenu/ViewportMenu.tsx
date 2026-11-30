import React, { useCallback, useEffect, useState } from 'react';
import { cx } from '../../../lib/utils/cx';

import type { EditorCameraMode } from '../../../lib/renderer/types';
import { useOutsideClick } from '../../../hooks/useOutsideClick';
import { ToolButton } from '../ToolButton';

import './ViewportMenu.css';

export interface ViewportMenuOption {
  label: string;
  checked: boolean;
  onToggle: () => void;
}

interface Props {
  /** The camera section, for renderers with an editor camera (Bevy). */
  camera?: { mode: EditorCameraMode; onSelect: (mode: EditorCameraMode) => void };
  options: ViewportMenuOption[];
}

const CAMERA_OPTIONS: { mode: EditorCameraMode; label: string }[] = [
  { mode: 'avatar', label: 'Follow player' },
  { mode: 'free', label: 'Free camera' },
];

const Check: React.FC = () => (
  <span
    className="viewport-menu-check"
    aria-hidden
  />
);

const ViewportMenu: React.FC<Props> = ({ camera, options }) => {
  const [open, setOpen] = useState(false);
  const close = useCallback(() => setOpen(false), []);
  const ref = useOutsideClick(close);
  const toggle = useCallback(() => setOpen(value => !value), []);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') close();
    };
    // A click in the engine viewport lands in its iframe, never on this document;
    // the host window losing focus is the only sign of it.
    window.addEventListener('blur', close);
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('blur', close);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [open, close]);

  const choose = (action: () => void) => {
    action();
    close();
  };

  return (
    <div
      className="ViewportMenu"
      ref={ref}
    >
      <ToolButton
        icon="menu"
        label="More options"
        aria-haspopup="menu"
        aria-expanded={open}
        hideHint={open}
        onClick={toggle}
      />
      {open && (
        <div
          className="viewport-menu-panel"
          role="menu"
          aria-label="More options"
        >
          {camera && (
            <>
              <div
                className="viewport-menu-section"
                role="presentation"
              >
                Camera <span className="viewport-menu-shortcut">[Shift+C]</span>
              </div>
              {CAMERA_OPTIONS.map(({ mode, label }) => (
                <button
                  key={mode}
                  type="button"
                  role="menuitemradio"
                  aria-checked={camera.mode === mode}
                  className={cx('viewport-menu-item', { checked: camera.mode === mode })}
                  onClick={() => choose(() => camera.onSelect(mode))}
                >
                  <Check />
                  {label}
                </button>
              ))}
              {options.length > 0 && (
                <div
                  className="viewport-menu-divider"
                  role="separator"
                />
              )}
            </>
          )}
          {options.map(option => (
            <button
              key={option.label}
              type="button"
              role="menuitemcheckbox"
              aria-checked={option.checked}
              className={cx('viewport-menu-item', { checked: option.checked })}
              onClick={() => choose(option.onToggle)}
            >
              <Check />
              {option.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
};

export default React.memo(ViewportMenu);
