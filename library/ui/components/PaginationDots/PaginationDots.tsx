import styles from './PaginationDots.module.css'

export type PaginationDotsProps = {
  /** How many pages there are. Nothing renders for one page or none. */
  count: number
  /** The page in view, counted from zero. */
  current: number
  /** Called with the page a dot stands for, counted from zero. */
  onSelect: (page: number) => void
  /**
   * `default` is Figma's `pagination-dots`: 14px dots and a 40px pill for the current page. `plain` is
   * decentraland.org's carousels and rails: 8px dots, the current one white. `lobby` is the Explorer
   * Lobby's: the default dots 10px apart, so each target is 24px square, with a brighter hover fill and a 200ms ease-out.
   */
  appearance?: 'default' | 'plain' | 'lobby'
  /**
   * The current page's fill. `ruby` (default) is the design's. `yellow` keeps 3:1 contrast on the purple of the
   * Explorer's loading screen, where ruby measures about 2:1. The `plain` look keeps its white current dot.
   */
  tone?: 'ruby' | 'yellow'
  /**
   * `compact` (default) keeps the design's 8px between dots. `minimum-target` gives each dot at least a
   * 24px square target, including in clipped containers. `wide` puts 24px between dots.
   */
  spacing?: 'compact' | 'minimum-target' | 'wide'
  /** The row's accessible name. With one, the dots are a named group. */
  label?: string
  /** A dot's accessible name, from its page counted from one. "Go to slide N" by default. */
  pageLabel?: (page: number, count: number) => string
  className?: string
  'data-testid'?: string
}

const slideName = (page: number): string => `Go to slide ${page}`

/**
 * A row of dots, one button per page, under a carousel or a rail. The current page's dot carries
 * `aria-current`; pressing a dot asks for its page.
 */
export function PaginationDots({
  count,
  current,
  onSelect,
  appearance = 'default',
  tone = 'ruby',
  spacing = 'compact',
  label,
  pageLabel = slideName,
  className,
  'data-testid': testId
}: PaginationDotsProps) {
  if (!(count > 1)) return null
  return (
    <div
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-appearance={appearance}
      data-tone={tone}
      data-spacing={spacing}
      data-testid={testId}
      {...(label ? { role: 'group', 'aria-label': label } : null)}
    >
      {Array.from({ length: count }, (_, page) => (
        <button
          key={page}
          type="button"
          className={styles.dot}
          aria-label={pageLabel(page + 1, count)}
          aria-current={page === current ? 'true' : undefined}
          onClick={() => onSelect(page)}
        />
      ))}
    </div>
  )
}
