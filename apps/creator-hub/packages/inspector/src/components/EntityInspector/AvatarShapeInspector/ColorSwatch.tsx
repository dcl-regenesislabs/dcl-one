import { useCallback, useRef, useState } from 'react';

import { ColorPanelPopover } from '../../ui/ColorPanel';

import styles from './AvatarShapeInspector.module.css';

type Props = {
  /** What it colours, for screen readers: "Skin colour", "Hair colour". */
  label: string;
  /** `#RRGGBB`; undefined when unset. */
  value?: string;
  /** What an unset colour looks like. */
  fallback: string;
  onChange: (hex: string) => void;
  /** Offered while the colour is set, to unset it (on the Player: back to each visitor's own). */
  onReset?: () => void;
  /** Shown for an unset colour instead of its hex, for example "Profile". */
  unsetText?: string;
  /** `field`: swatch and hex (Figma `editor/input`); `swatch`: the 20px swatch of a slot row. */
  variant?: 'field' | 'swatch';
};

/** A colour of the avatar, opening the Creator Hub colour panel. */
export function ColorSwatch({
  label,
  value,
  fallback,
  onChange,
  onReset,
  unsetText,
  variant = 'field',
}: Props) {
  const [open, setOpen] = useState(false);
  const anchorRef = useRef<HTMLButtonElement>(null);
  const close = useCallback(() => setOpen(false), []);
  const color = value ?? fallback;

  return (
    <>
      <button
        ref={anchorRef}
        type="button"
        className={variant === 'field' ? styles.colorField : styles.swatchButton}
        aria-label={`${label}: ${value ? value.slice(1) : (unsetText ?? fallback.slice(1))}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={event => {
          event.stopPropagation();
          setOpen(o => !o);
        }}
      >
        <span
          className={styles.swatch}
          data-unset={(!value && !!unsetText) || undefined}
          style={{ backgroundColor: color }}
        />
        {variant === 'field' && (
          <span className={styles.colorValue}>
            {value ? value.slice(1) : (unsetText ?? fallback.slice(1))}
          </span>
        )}
      </button>
      <ColorPanelPopover
        anchorRef={anchorRef}
        open={open}
        onClose={close}
        value={color}
        onChange={onChange}
        footer={
          onReset && value ? (
            <button
              type="button"
              className={styles.resetColor}
              onClick={() => {
                onReset();
                close();
              }}
            >
              Use each visitor's own colour
            </button>
          ) : undefined
        }
      />
    </>
  );
}
