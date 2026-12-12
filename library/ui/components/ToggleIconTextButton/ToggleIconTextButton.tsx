import type { ButtonHTMLAttributes, ReactNode, Ref } from 'react'
import styles from './ToggleIconTextButton.module.css'

export type ToggleIconTextButtonProps = Omit<
  ButtonHTMLAttributes<HTMLButtonElement>,
  'aria-disabled' | 'aria-pressed' | 'children' | 'dangerouslySetInnerHTML' | 'type'
> & {
  /** The visible text and accessible name. */
  label: string
  /** A decorative glyph before the label, drawn in the label's colour. */
  icon: ReactNode
  /** Whether the button is on; exposed as `aria-pressed`. */
  selected: boolean
  /** `web` is white with a dark label when selected; `explorer` is orange with a light label. */
  product?: 'web' | 'explorer'
  /** 56, 48, 40 or 32px tall on desktop; 56, 52, 48 or 44px on mobile. */
  size?: 'xl' | 'lg' | 'md' | 'sm'
  /** `responsive` uses the mobile height below 768px; the mobile button has no hover state. */
  viewport?: 'desktop' | 'mobile' | 'responsive'
  ref?: Ref<HTMLButtonElement>
}

/** A selectable rectangular button with an icon and a label, for tabs, filters and title bars. */
export function ToggleIconTextButton({
  label,
  icon,
  selected,
  product = 'web',
  size = 'md',
  viewport = 'desktop',
  className,
  ...rest
}: ToggleIconTextButtonProps) {
  if (typeof label !== 'string' || !label.trim())
    throw new Error('ToggleIconTextButton requires a non-empty label')
  return (
    <button
      {...rest}
      dangerouslySetInnerHTML={undefined}
      type="button"
      aria-pressed={selected}
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-product={product}
      data-size={size}
      data-viewport={viewport}
    >
      <span className={styles.icon} aria-hidden="true">
        {icon}
      </span>
      <span className={styles.label}>{label}</span>
    </button>
  )
}
