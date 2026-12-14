import type { InputHTMLAttributes, Ref } from 'react'
import { GeneralCheck } from '../../foundations/icons/general'
import styles from './Radio.module.css'

export type RadioSize = 'sm' | 'md' | 'lg'
export type RadioVariant = 'outline' | 'filled'
/**
 * `ring` is the radio's own circle and dot. `check` draws Checkbox's box and check on the radio, for a single choice
 * the design draws with checkboxes, such as the payment-option rows.
 */
export type RadioLook = 'ring' | 'check'

export type RadioControlProps = Omit<
  InputHTMLAttributes<HTMLInputElement>,
  'type' | 'role' | 'children' | 'dangerouslySetInnerHTML' | 'size' | 'aria-checked'
> & {
  size?: RadioSize
  variant?: RadioVariant
  look?: RadioLook
  ref?: Ref<HTMLInputElement>
}

export type RadioProps = RadioControlProps &
  (
    | { 'aria-label': string; 'aria-labelledby'?: string }
    | { 'aria-label'?: string; 'aria-labelledby': string }
  )

/** The native input supplies group selection, arrow keys, form submission and the disabled state. */
export function RadioControl({
  size = 'md',
  variant = 'outline',
  look = 'ring',
  className,
  ...input
}: RadioControlProps) {
  return (
    <span
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-size={size}
      data-variant={variant}
      data-look={look === 'check' ? 'check' : undefined}
    >
      <input {...input} type="radio" className={styles.input} />
      <span className={styles.halo} aria-hidden="true" />
      {look === 'check' ? (
        <span className={styles.box} aria-hidden="true">
          <GeneralCheck className={styles.check} />
        </span>
      ) : (
        <span className={styles.ring} aria-hidden="true" />
      )}
    </span>
  )
}

export function Radio(props: RadioProps) {
  return <RadioControl {...props} />
}
