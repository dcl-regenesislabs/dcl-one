import type { ReactNode } from 'react'
import { RadioControl, type RadioControlProps } from '../Radio/Radio'
import styles from './RadioLabel.module.css'

export type RadioLabelProps = Omit<RadioControlProps, 'aria-label' | 'aria-labelledby'> & {
  label: ReactNode
  /** Place the text before or after the radio. */
  labelPosition?: 'start' | 'end'
  /** Optional help control kept outside the native label. */
  help?: ReactNode
}

export function RadioLabel({
  label,
  labelPosition = 'end',
  className,
  help,
  ...radio
}: RadioLabelProps) {
  return (
    <span className={[styles.root, className].filter(Boolean).join(' ')}>
      <label className={styles.label} data-position={labelPosition} data-disabled={radio.disabled || undefined}>
        <RadioControl {...radio} />
        <span className={styles.text}>{label}</span>
      </label>
      {help}
    </span>
  )
}
