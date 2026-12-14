import { BODY_SHAPE_A, BODY_SHAPE_B, canonicalBodyShape } from '../../lib/logic/wearables';
import { cx } from '../../lib/utils/cx';

import styles from './BodyShapeToggle.module.css';

export type BodyShapeOption = { urn: string; label: string; title: string };

/** Body A and Body B, as the Figma `toggle-tabs` label them. */
export const BODY_SHAPE_OPTIONS: readonly BodyShapeOption[] = [
  { urn: BODY_SHAPE_A, label: 'A', title: 'Body A' },
  { urn: BODY_SHAPE_B, label: 'B', title: 'Body B' },
];

type Props = {
  value: string;
  onChange: (urn: string) => void;
  /** Defaults to Body A and Body B; the Player adds "Profile" (an empty URN). */
  options?: readonly BodyShapeOption[];
  className?: string;
};

/**
 * The body shape choice (Figma `toggle-tabs`): joined tabs, the chosen one in System/Blue Dark 2.
 * The AvatarShape panel and the wearable preview in Local Assets both use it.
 */
export function BodyShapeToggle({
  value,
  onChange,
  options = BODY_SHAPE_OPTIONS,
  className,
}: Props) {
  return (
    <div
      className={cx(styles.root, className)}
      role="group"
      aria-label="Body shape"
    >
      {options.map(option => (
        <button
          key={option.urn}
          type="button"
          className={styles.tab}
          aria-pressed={canonicalBodyShape(value) === option.urn}
          aria-label={option.title}
          title={option.title}
          onClick={() => onChange(option.urn)}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}
