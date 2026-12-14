import type { ElementType } from 'react'
import { GeneralLeftArrow, GeneralRightArrow } from '../../foundations/icons/general'
import type { PolymorphicLinkProps } from '../../link.helpers'
import styles from './TextArrow.module.css'

export type TextArrowProps<C extends ElementType = 'a'> = PolymorphicLinkProps<
  C,
  {
    /** The link's text and accessible name ("See all", "Back"); `sm` sets it in capitals. */
    label: string
    /** `end` puts the chevron after the label ("See all ›"), `start` before it ("‹ Back"). */
    arrow?: 'end' | 'start'
    size?: 'sm' | 'lg'
    /** `responsive` uses the mobile height below 768px; the mobile link has no hover state. */
    viewport?: 'desktop' | 'mobile' | 'responsive'
    /** The label is the link's only content. */
    dangerouslySetInnerHTML?: never
  }
>

/** A text link with a chevron, for a section's "See all" or a page's "Back". */
export function TextArrow<C extends ElementType = 'a'>({
  as,
  label,
  arrow = 'end',
  size = 'sm',
  viewport = 'desktop',
  className,
  ...rest
}: TextArrowProps<C>) {
  if (typeof label !== 'string' || !label.trim()) throw new Error('TextArrow requires a non-empty label')
  if ((as === undefined || as === 'a') && typeof (rest as { href?: unknown }).href !== 'string')
    throw new Error('TextArrow requires an href, or a link component as `as`')
  const Link: ElementType = as ?? 'a'
  const Chevron = arrow === 'start' ? GeneralLeftArrow : GeneralRightArrow
  return (
    <Link
      {...rest}
      dangerouslySetInnerHTML={undefined}
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-arrow={arrow}
      data-size={size}
      data-viewport={viewport}
    >
      {arrow === 'start' ? <Chevron className={styles.chevron} aria-hidden="true" /> : null}
      <span className={styles.label}>{label}</span>
      {arrow === 'end' ? <Chevron className={styles.chevron} aria-hidden="true" /> : null}
    </Link>
  )
}
