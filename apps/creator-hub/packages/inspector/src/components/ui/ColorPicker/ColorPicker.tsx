import React, { useCallback, useRef, useState } from 'react';
import { cx } from '../../../lib/utils/cx';

import { TextField } from '../TextField';
import { ColorPanelPopover, normalizeHex } from '../ColorPanel';

import { type Props } from './types';

import './ColorPicker.css';

/**
 * A colour field: the swatch and hex value, opening the Creator Hub colour panel beside it.
 * `onChange` gets an input-like event whose `target.value` is the colour as `#RRGGBB`, so it drops
 * in where a text field's handler went.
 */
const ColorPicker: React.FC<Props> = ({
  className,
  label,
  disabled,
  value = '#FFFFFF',
  error,
  onChange,
}) => {
  const [open, setOpen] = useState(false);
  // While the panel is open the field shows the colour being picked, so a lagging engine
  // round-trip can't snap it back mid-drag; closed, it shows `value` again (undo, another entity).
  const [picked, setPicked] = useState<string | null>(null);
  const anchorRef = useRef<HTMLDivElement>(null);
  // Several entities with different colours give `--`, and a clearable colour can be empty: the
  // field shows them as they are, and the panel starts from white without writing it.
  const color = (open && picked) || normalizeHex(value.toString());

  const handlePick = useCallback(
    (hex: string) => {
      setPicked(hex);
      if (!onChange) return;
      const target = { value: hex } as HTMLInputElement;
      onChange({ target, currentTarget: target } as React.ChangeEvent<HTMLInputElement>);
    },
    [onChange],
  );

  const close = useCallback(() => {
    setOpen(false);
    setPicked(null);
  }, []);

  return (
    <div
      ref={anchorRef}
      className={cx('ColorPickerContainer', className, { error, disabled })}
    >
      <TextField
        className="ColorPickerTextField"
        label={label}
        placeholder="Pick a colour"
        onClick={() => !disabled && setOpen(o => !o)}
        value={color ? color.slice(1) : value.toString()}
        error={error}
        disabled={disabled}
        leftContent={
          <span
            className="ColorPreview"
            data-unset={!color || undefined}
            style={color ? { backgroundColor: color } : undefined}
          />
        }
        aria-haspopup="dialog"
        aria-expanded={open}
        readOnly
      />
      <ColorPanelPopover
        anchorRef={anchorRef}
        open={open}
        onClose={close}
        value={color ?? '#FFFFFF'}
        onChange={handlePick}
      />
    </div>
  );
};

export default React.memo(ColorPicker);
