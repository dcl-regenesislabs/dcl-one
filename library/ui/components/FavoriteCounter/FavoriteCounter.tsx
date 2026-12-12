import type { MouseEvent, Ref } from 'react'
import { MarkAsFavorite } from '../MarkAsFavorite/MarkAsFavorite'
import styles from './FavoriteCounter.module.css'

export type FavoriteCounterTheme = 'light' | 'dark'

export type FavoriteCounterSize = 'md' | 'sm'

type CountBase = {
  /** The saves as shown, formatted and localized by the caller. */
  text: string
  /** A hover hint for the count. */
  title?: string
  'data-testid'?: string
}

/**
 * The count beside the heart. Plain text by default, which a press on reaches the heart and which assistive technology
 * does not read: the heart's `aria-label` names it. With `onClick` it is its own button, such as one that lists who saved
 * the item, named by its own `aria-label`, and the heart keeps the rest of the pill.
 */
export type FavoriteCounterCount = CountBase &
  (
    | { onClick?: undefined; 'aria-label'?: undefined; 'aria-haspopup'?: undefined; ref?: undefined }
    | {
        onClick: () => void
        /** The count button's name, localized by the caller: what it shows and what it opens. */
        'aria-label': string
        'aria-haspopup'?: 'dialog'
        ref?: Ref<HTMLButtonElement>
      }
  )

export type FavoriteCounterProps = {
  /** The heart's action and subject, localized by the caller. */
  'aria-label': string
  /** Whether the item is in the user's favorites: the heart fills. */
  selected: boolean
  /** The heart's press, with its click: a caller inside a link or a card can stop it there. */
  onToggle: (event: MouseEvent<HTMLButtonElement>) => void
  /** The saves beside the heart. Leave it out while they are unknown: the pill shows the heart alone. */
  count?: FavoriteCounterCount
  /** `light` is the white pill (the Shop's card hover), `dark` the 10% white pill (the product page). */
  theme?: FavoriteCounterTheme
  /** md is 40px with a 20px heart and body/md-strong count; sm is 24px with a 16px heart and a 12px count. */
  size?: FavoriteCounterSize
  /** A request is running: the heart is busy and a press does nothing (see MarkAsFavorite). */
  busy?: boolean
  className?: string
}

/**
 * Figma `favorite-counter`: the favorite heart and the item's saves in one pill. A press anywhere on the pill toggles the
 * heart, except on a count that has its own action.
 */
export function FavoriteCounter({
  'aria-label': ariaLabel,
  selected,
  onToggle,
  count,
  theme = 'light',
  size = 'md',
  busy = false,
  className
}: FavoriteCounterProps) {
  return (
    <span
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-theme={theme}
      data-size={size}
      data-busy={busy || undefined}
      data-alone={count ? undefined : true}
    >
      <MarkAsFavorite
        className={styles.heart}
        aria-label={ariaLabel}
        selected={selected}
        busy={busy}
        size={size}
        onClick={onToggle}
      />
      {count?.onClick ? (
        <button
          ref={count.ref}
          type="button"
          className={styles.count}
          title={count.title}
          aria-label={count['aria-label']}
          aria-haspopup={count['aria-haspopup']}
          data-testid={count['data-testid']}
          onClick={count.onClick}
        >
          {count.text}
        </button>
      ) : count ? (
        <span className={styles.count} title={count.title} data-testid={count['data-testid']} aria-hidden="true">
          {count.text}
        </span>
      ) : null}
    </span>
  )
}
