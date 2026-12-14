import addIcon from '../../assets/quantity-add.svg'
import removeIcon from '../../assets/quantity-remove.svg'
import { MaskIcon } from '../MaskIcon/MaskIcon'
import styles from './QuantityButton.module.css'

export type QuantityButtonProps = {
  direction: 'decrease' | 'increase'
  label: string
  size?: 'sm' | 'md'
  disabled?: boolean
  onClick: () => void
  /** Displays a design state in static examples. */
  forceState?: 'hover' | 'pressed'
}

export function QuantityButton({
  direction,
  label,
  size = 'md',
  disabled,
  onClick,
  forceState
}: QuantityButtonProps) {
  return (
    <button
      type="button"
      className={styles.root}
      data-size={size}
      data-force-state={forceState}
      aria-label={label}
      disabled={disabled}
      onClick={onClick}
    >
      <MaskIcon
        className={styles.icon}
        src={direction === 'increase' ? addIcon : removeIcon}
        size={size === 'md' ? 24 : 16}
      />
    </button>
  )
}
