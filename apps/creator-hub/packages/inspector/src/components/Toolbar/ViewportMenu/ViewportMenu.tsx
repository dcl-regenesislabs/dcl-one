import React, { useCallback, useEffect, useState } from 'react';

import { EditorCheckmark, GeneralMenu } from '@dcl/one-ui';

import type { EditorCameraMode } from '../../../lib/renderer/types';
import { useOutsideClick } from '../../../hooks/useOutsideClick';
import { ToolButton } from '../ToolButton';

import styles from './ViewportMenu.module.css';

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

const Check: React.FC<{ checked: boolean }> = ({ checked }) => (
  <span
    className={styles.check}
    aria-hidden
  >
    {checked && <EditorCheckmark size={14} />}
  </span>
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
      className={styles.root}
      ref={ref}
    >
      <ToolButton
        className={styles.trigger}
        label="More options"
        aria-haspopup="menu"
        aria-expanded={open}
        hideHint={open}
        onClick={toggle}
      >
        <GeneralMenu size={16} />
      </ToolButton>
      {open && (
        <div
          className={styles.panel}
          role="menu"
          aria-label="More options"
        >
          {camera && (
            <>
              <div
                className={styles.section}
                role="presentation"
              >
                Camera <span className={styles.shortcut}>[Shift+C]</span>
              </div>
              {CAMERA_OPTIONS.map(({ mode, label }) => (
                <button
                  key={mode}
                  type="button"
                  role="menuitemradio"
                  aria-checked={camera.mode === mode}
                  className={styles.item}
                  onClick={() => choose(() => camera.onSelect(mode))}
                >
                  <Check checked={camera.mode === mode} />
                  {label}
                </button>
              ))}
              {options.length > 0 && (
                <div
                  className={styles.divider}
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
              className={styles.item}
              onClick={() => choose(option.onToggle)}
            >
              <Check checked={option.checked} />
              {option.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
};

export default React.memo(ViewportMenu);
