import type { ButtonHTMLAttributes } from 'react'
import { GeneralFavoritesBlocked } from '../../foundations/icon-additions'
import { GeneralFavorites } from '../../foundations/icons/general'
import styles from './MarkAsFavorite.module.css'

export type MarkAsFavoriteSize = 'xl' | 'lg' | 'md' | 'sm'

export type MarkAsFavoriteViewport = 'desktop' | 'mobile' | 'responsive'

export type MarkAsFavoriteProps = Omit<
  ButtonHTMLAttributes<HTMLButtonElement>,
  'children' | 'aria-pressed' | 'aria-label' | 'disabled'
> & {
  /** The action and its subject, localized by the caller; include the count when one is shown beside the heart. */
  'aria-label': string
  /** Whether the item is in the user's favorites (Figma `Selected`: a Primary fill inside the Snow outline). */
  selected: boolean
  /** Heart size: xl 32px, lg 26px (the default), md 20px, sm 16px. */
  size?: MarkAsFavoriteSize
  /**
   * `desktop` hugs the heart; `mobile` pads it to a touch target (xl 56, lg 52, md 48px; sm keeps 16px with a 44px
   * invisible hit area) and drops the hover look; `responsive` is mobile below 768px or with a coarse pointer.
   */
  viewport?: MarkAsFavoriteViewport
  /**
   * The item cannot be favorited (Figma `Blocked`): the favorites-blocked glyph, `aria-disabled` and no `aria-pressed`.
   * It stays in the tab order so its label is announced, and a press does nothing.
   */
  blocked?: boolean
  /**
   * A request is running: `aria-busy` and `aria-disabled`, a press does nothing, and it keeps the focus and the state it
   * shows, so a keyboard user hears the new state when the caller updates `selected`.
   */
  busy?: boolean
}

const glyphSize: Record<MarkAsFavoriteSize, number> = { xl: 32, lg: 26, md: 20, sm: 16 }

/** The favorite toggle (heart). The caller owns the saved state, the request and any count or error message. */
export function MarkAsFavorite({
  selected,
  size = 'lg',
  viewport = 'desktop',
  blocked = false,
  busy = false,
  className,
  type = 'button',
  onClick,
  ...rest
}: MarkAsFavoriteProps) {
  const px = glyphSize[size]
  const inert = blocked || busy
  return (
    <button
      {...rest}
      type={type}
      className={[styles.root, className].filter(Boolean).join(' ')}
      aria-pressed={blocked ? undefined : selected}
      aria-busy={busy || undefined}
      aria-disabled={inert || undefined}
      onClick={(event) => {
        // Not native `disabled`: that would drop the focus to the body while a request runs.
        if (inert) {
          event.preventDefault()
          return
        }
        onClick?.(event)
      }}
      data-size={size}
      data-viewport={viewport}
      data-state={blocked ? 'blocked' : selected ? 'selected' : 'default'}
    >
      <span className={styles.glyph} aria-hidden="true">
        {blocked ? (
          <GeneralFavoritesBlocked size={px} focusable="false" />
        ) : (
          <GeneralFavorites size={px} focusable="false" />
        )}
      </span>
    </button>
  )
}
