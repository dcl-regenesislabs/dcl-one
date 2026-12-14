import React, { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { HexColorPicker } from 'react-colorful';

import { usePopoverPosition } from '../usePopoverPosition';

import styles from './ColorPanel.module.css';

const HEX = /^#?([0-9a-f]{3}|[0-9a-f]{6}|[0-9a-f]{8})$/i;

/**
 * `abc`, `#aabbcc` → `#AABBCC`; `#RRGGBBAA` gives its `#RRGGBB`. Undefined when `text` is not a
 * hex colour, for example the `--` of a field showing several entities' different colours.
 */
export function normalizeHex(text: string): string | undefined {
  const match = HEX.exec(text.trim());
  if (!match) return undefined;
  const digits =
    match[1].length === 3
      ? match[1]
          .split('')
          .map(c => c + c)
          .join('')
      : match[1].slice(0, 6);
  return `#${digits.toUpperCase()}`;
}

export type ColorPanelProps = {
  /** `#RRGGBB`. */
  value: string;
  onChange: (value: string) => void;
};

/**
 * The Creator Hub colour picker (Figma `ColourPanel`): a saturation and brightness square, a hue
 * slider and the hex value as text.
 */
export function ColorPanel({ value, onChange }: ColorPanelProps) {
  const hex = normalizeHex(value) ?? '#FFFFFF';
  // What the user is typing; the field shows the value again once they leave it.
  const [hexDraft, setHexDraft] = useState<string | null>(null);
  const commit = (text: string) => {
    const next = normalizeHex(text);
    if (next && next !== hex) onChange(next);
  };

  return (
    <div className={styles.panel}>
      <HexColorPicker
        color={hex}
        onChange={next => onChange(normalizeHex(next) ?? hex)}
      />
      <label className={styles.hex}>
        <span
          className={styles.swatch}
          style={{ backgroundColor: hex }}
          aria-hidden="true"
        />
        <input
          aria-label="Hex colour"
          spellCheck={false}
          maxLength={9}
          value={hexDraft ?? hex.slice(1)}
          onChange={event => {
            const text = event.target.value;
            setHexDraft(text);
            // `abc` may be on its way to `abcdef`: a short value applies on Enter or on leaving
            if (/^#?([0-9a-f]{6}|[0-9a-f]{8})$/i.test(text.trim())) commit(text);
          }}
          onKeyDown={event => {
            if (event.key === 'Enter' && hexDraft !== null) commit(hexDraft);
          }}
          onBlur={() => {
            if (hexDraft !== null) commit(hexDraft);
            setHexDraft(null);
          }}
        />
      </label>
    </div>
  );
}

export type ColorPanelPopoverProps = ColorPanelProps & {
  anchorRef: React.RefObject<HTMLElement>;
  open: boolean;
  onClose: () => void;
  /** Shown under the panel, for example a button that unsets the colour. */
  footer?: React.ReactNode;
};

/** The colour panel beside the field that opened it. Escape and a click outside close it. */
export function ColorPanelPopover({
  anchorRef,
  open,
  onClose,
  footer,
  ...panel
}: ColorPanelPopoverProps): React.ReactElement | null {
  const popoverRef = useRef<HTMLDivElement>(null);
  const position = usePopoverPosition({
    anchorRef,
    popoverRef,
    open,
    onDismiss: onClose,
    side: 'left',
    gap: 12,
  });

  useEffect(() => {
    if (!open) return;
    // Captured, so a flyout or modal under the panel stays open: Escape closes the panel first.
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.stopPropagation();
      onClose();
    };
    document.addEventListener('keydown', onKey, true);
    return () => document.removeEventListener('keydown', onKey, true);
  }, [open, onClose]);

  if (!open) return null;
  return createPortal(
    <div
      ref={popoverRef}
      className={styles.popover}
      data-color-panel
      role="dialog"
      aria-label="Colour"
      style={{ top: position.top, left: position.left }}
    >
      <ColorPanel {...panel} />
      {footer && <div className={styles.footer}>{footer}</div>}
    </div>,
    document.body,
  );
}
