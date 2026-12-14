import { QuantityButton, type QuantityButtonProps } from '../QuantityButton/QuantityButton'
import styles from './QuantityStepper.module.css'

export type QuantityStepperProps = {
  value: number
  onChange: (value: number) => void
  label: string
  decreaseLabel: string
  increaseLabel: string
  size?: QuantityButtonProps['size']
  min?: number
  max?: number
  disabled?: boolean
}

/** A controlled whole-number quantity. Callers supply the current value and the accessible names. */
export function QuantityStepper({
  value,
  onChange,
  label,
  decreaseLabel,
  increaseLabel,
  size = 'md',
  min = 1,
  max = Number.MAX_SAFE_INTEGER,
  disabled = false
}: QuantityStepperProps) {
  const unavailable =
    disabled ||
    !Number.isSafeInteger(value) ||
    !Number.isSafeInteger(min) ||
    !Number.isSafeInteger(max) ||
    min > max

  // A stock update can leave a controlled value outside the new bounds. The next enabled
  // action returns it to the range in one step so callbacks always receive a valid quantity.
  return (
    <div role="group" aria-label={label} className={styles.root} data-size={size} data-disabled={unavailable}>
      <QuantityButton
        direction="decrease"
        label={decreaseLabel}
        size={size}
        disabled={unavailable || value <= min}
        onClick={() => onChange(Math.min(value - 1, max))}
      />
      <output className={styles.value} aria-live="polite">
        {value}
      </output>
      <QuantityButton
        direction="increase"
        label={increaseLabel}
        size={size}
        disabled={unavailable || value >= max}
        onClick={() => onChange(Math.max(value + 1, min))}
      />
    </div>
  )
}
