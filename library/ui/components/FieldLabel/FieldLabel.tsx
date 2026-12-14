import type { LabelHTMLAttributes, ReactNode } from 'react'
import styles from './FieldLabel.module.css'

export type FieldLabelProps = LabelHTMLAttributes<HTMLLabelElement> & {
  /** A helper line under the label. */
  sublabel?: ReactNode
  /** A short superscript after the label, for example "Optional". */
  notice?: ReactNode
  /** A mark before the text, such as the field's icon. It is decoration: the text names the field. */
  icon?: ReactNode
  /** `caps` is the small capitals of a field in a grid of them, with no space kept under it. */
  variant?: 'default' | 'caps'
}

/** A form field's label, with an optional mark before it, a notice beside it and a helper line under it. */
export function FieldLabel({
  children,
  sublabel,
  notice,
  icon,
  variant = 'default',
  className,
  ...rest
}: FieldLabelProps) {
  const label = (
    <label
      {...rest}
      className={[styles.root, variant === 'caps' && styles.caps, className].filter(Boolean).join(' ')}
    >
      {icon != null && (
        <span className={styles.icon} aria-hidden="true">
          {icon}
        </span>
      )}
      {variant === 'caps' ? <span className={styles.text}>{children}</span> : children}
      {notice != null && <sup className={styles.notice}>{notice}</sup>}
    </label>
  )
  if (sublabel == null) return label
  return (
    <span className={styles.group}>
      {label}
      <span className={styles.sub}>{sublabel}</span>
    </span>
  )
}
