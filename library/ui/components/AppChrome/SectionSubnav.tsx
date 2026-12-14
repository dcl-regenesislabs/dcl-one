import { useRef, type ComponentPropsWithoutRef } from 'react'
import { useScrolledMark } from '../../hooks/useScrolledMark'
import styles from './SectionSubnav.module.css'

/** The violet field as a class, for an element that paints it itself. */
export const sectionField = styles.field

export type SectionSubnavProps = ComponentPropsWithoutRef<'div'> & {
  /** Paints the section's violet field behind the whole page. */
  pageField?: boolean
  /** The translucent wash that deepens once the page scrolls. */
  washed?: boolean
}

/** A section's sub nav under Sites' top bar, as the Shop and Create draw it; `data-section-subnav` lets the top bar match it. */
export default function SectionSubnav({ pageField = true, washed = true, className, ...props }: SectionSubnavProps) {
  const ref = useRef<HTMLDivElement>(null)
  useScrolledMark(ref)
  const classes = [pageField && styles.page, washed && styles.wash, className].filter(Boolean).join(' ')
  return <div ref={ref} className={classes || undefined} data-section-subnav="" {...props} />
}
