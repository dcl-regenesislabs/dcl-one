import type { ReactNode } from 'react';
import { forwardRef } from 'react';

import type { WearableCategory } from '../../../lib/logic/wearables';
import { InfoTooltip } from '../../ui';
import { CategoryIcon } from './CategoryIcon';
import { Close, WarningError } from './designIcons';

import styles from './AvatarShapeInspector.module.css';

/** Shown on a wearable or emote another creator published (a URN outside the base collections). */
export const otherCreatorWarning = (kind: 'wearable' | 'emote') =>
  `Make sure you have the creator's permission to use this ${kind} on your scene if it isn't your creation.`;

type Props = {
  /** The slot, for the icon when there is no thumbnail. */
  category?: WearableCategory;
  label: string;
  name: string;
  thumbnail?: string;
  /** Drawn when there is no thumbnail; defaults to the slot's icon. */
  icon?: ReactNode;
  /** Another creator's wearable: the row shows the conflict warning. */
  warning?: string;
  /** The colour swatch of a slot that takes one. */
  swatch?: ReactNode;
  /** Extra buttons before the remove button, for example "Play again". */
  actions?: ReactNode;
  /** Opens the picker of this slot. */
  onOpen: (event: React.MouseEvent<HTMLButtonElement>) => void;
  /** Absent on a slot that can't be emptied (eyes, eyebrows, mouth). */
  onRemove?: () => void;
  removeLabel?: string;
  /** The row whose picker is open. */
  active?: boolean;
};

/**
 * One slot of the avatar (Figma `wearable-slot-row`): the item's thumbnail, the slot and the item's
 * name. A click opens the slot's picker.
 */
export const WearableSlotRow = forwardRef<HTMLDivElement, Props>(function WearableSlotRow(
  {
    category,
    label,
    name,
    thumbnail,
    icon,
    warning,
    swatch,
    actions,
    onOpen,
    onRemove,
    removeLabel,
    active,
  },
  ref,
) {
  return (
    <div
      ref={ref}
      className={styles.slotRow}
      data-active={active || undefined}
      data-slot={category}
      data-flyout-anchor
    >
      <button
        type="button"
        className={styles.slotMain}
        onClick={onOpen}
        aria-label={`${label}: ${name}.${warning ? ` ${warning}` : ''} Choose another`}
        aria-expanded={active}
      >
        <span className={styles.slotThumb}>
          {thumbnail ? (
            <img
              src={thumbnail}
              alt=""
            />
          ) : (
            (icon ?? <CategoryIcon category={category} />)
          )}
        </span>
        <span className={styles.slotText}>
          <span className={styles.slotLabel}>
            {label}
            {warning && (
              <span className={styles.slotWarning}>
                <InfoTooltip
                  text={warning}
                  position="top center"
                  trigger={<WarningError className={styles.slotWarningIcon} />}
                />
              </span>
            )}
          </span>
          <span className={styles.slotName}>{name}</span>
        </span>
      </button>
      {swatch}
      {actions}
      {onRemove && (
        <button
          type="button"
          className={styles.slotRemove}
          aria-label={removeLabel ?? `Remove ${name}`}
          title={removeLabel ?? 'Remove'}
          onClick={onRemove}
        >
          <Close />
        </button>
      )}
    </div>
  );
});
