import { useState } from 'react'
import { CardActionButton } from '../../../components/CardActionButton/CardActionButton'
import { Spinner } from '../../../components/Spinner/Spinner'
import type { PlaceDetailProps } from './PlaceDetail'
import styles from './PlaceDetail.module.css'
import {
  GeneralDislike,
  GeneralDislikeFilled,
  GeneralFavorites,
  GeneralFavoritesFilled,
  GeneralLike,
  GeneralLikeFilled
} from '../../../foundations/icons'
export type PlaceRatingProps = Pick<
  PlaceDetailProps,
  'viewer' | 'viewerLoading' | 'onViewerRetry' | 'account' | 'onLike' | 'onFavorite'
>
/** What the visitor pressed under one account; a field they did not press follows the account's saved state. */
type OwnRating = { account: string | null; liked?: boolean | null; favorite?: boolean }

const glyph = { focusable: false, 'aria-hidden': true } as const

/**
 * The like, dislike and favorite buttons for the current account. A press shows at once and is then saved by the
 * host; a save that fails (signed out included) puts the button back. Without the host's writes there are no buttons.
 */
export function usePlaceRating({
  place,
  viewer = null,
  viewerLoading,
  onViewerRetry,
  account = null,
  onLike,
  onFavorite
}: PlaceRatingProps & { place?: { id: string } }) {
  const [own, setOwn] = useState<OwnRating>({ account })
  if (!place || !onLike || !onFavorite) return null
  const mine = own.account === account ? own : { account }
  const liked = mine.liked !== undefined ? mine.liked : (viewer?.liked ?? null)
  const favorite = mine.favorite ?? viewer?.favorite ?? false
  const unknown = Boolean(account) && !viewer
  const loading = unknown && viewerLoading
  const id = place.id
  const like = (value: boolean) => {
    if (unknown) return onViewerRetry?.()
    const next = liked === value ? null : value
    setOwn({ ...mine, liked: next })
    onLike(id, next).catch(() =>
      setOwn((now) => (now.account === account ? { ...now, liked: mine.liked } : now))
    )
  }
  const save = () => {
    if (unknown) return onViewerRetry?.()
    setOwn({ ...mine, favorite: !favorite })
    onFavorite(id, !favorite).catch(() =>
      setOwn((now) => (now.account === account ? { ...now, favorite: mine.favorite } : now))
    )
  }
  return (
    <div
      className={styles.rating}
      role="group"
      aria-label="Rate and save this place"
      aria-busy={loading || undefined}
    >
      <CardActionButton
        appearance="toggle"
        size="lg"
        aria-label="Like"
        aria-disabled={unknown || undefined}
        aria-pressed={unknown ? undefined : liked === true}
        onClick={() => like(true)}
        icon={liked === true ? <GeneralLikeFilled {...glyph} /> : <GeneralLike {...glyph} />}
      />
      <CardActionButton
        appearance="toggle"
        size="lg"
        aria-label="Dislike"
        aria-disabled={unknown || undefined}
        aria-pressed={unknown ? undefined : liked === false}
        onClick={() => like(false)}
        icon={liked === false ? <GeneralDislikeFilled {...glyph} /> : <GeneralDislike {...glyph} />}
      />
      <CardActionButton
        appearance="toggle"
        size="lg"
        aria-label="Favorite"
        aria-disabled={unknown || undefined}
        aria-pressed={unknown ? undefined : favorite}
        onClick={save}
        icon={favorite ? <GeneralFavoritesFilled {...glyph} /> : <GeneralFavorites {...glyph} />}
      />
      {loading && <Spinner size={16} variant="light" label="Loading saved place actions" />}
    </div>
  )
}

export function PlaceRating(props: PlaceRatingProps & { place: { id: string } }) {
  return usePlaceRating(props)
}
