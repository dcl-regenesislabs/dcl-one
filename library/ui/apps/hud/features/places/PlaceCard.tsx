import { useState, type ComponentProps } from 'react'
import { PlaceCard as SharedPlaceCard } from '@dcl/one-ui'
import {
  placeCoords,
  placeCreator,
  placeIsFeatured,
  placePlayers,
  placeRating,
  type DiscoverPlace
} from '@explorer-core/features/places/placesApi'
import { useOptionalSession } from '../session/SessionContext'
import { canJumpToPlace, PlaceActionButtons, PlaceJumpIn, usePlaceActions } from './PlaceActions'
import styles from './PlacesPage.module.css'
import { useCreatorName } from './useCreatorName'

const cardAccess = {
  allowed: 'public',
  invited: 'private',
  denied: 'no-access',
  password: 'password',
  failed: 'public',
  checking: 'public'
} as const

type Travel = (place: DiscoverPlace) => boolean

/** `signedRow`: the row came from a signed read, so it already holds the player's votes, and a
 *  World's access is read at once rather than when the pointer first reaches the card.
 *  `keepDetails`: the creator, rating and coordinates stay shown while the actions are. */
export function PlaceCard({ place, onClick, onTravel, signedRow = false, keepDetails = false }: { place: DiscoverPlace; onClick: () => void; onTravel?: Travel; signedRow?: boolean; keepDetails?: boolean }): React.JSX.Element {
  const session = useOptionalSession()
  const creator = useCreatorName(placeCreator(place))
  const card: ComponentProps<typeof SharedPlaceCard> = {
    product: 'explorer',
    title: place.title || (place.world ? (place.world_name ?? '') : 'Untitled'),
    openAction: onClick,
    image: place.image ?? undefined,
    lazyCover: true,
    creator: creator ? { name: creator } : undefined,
    coords: placeCoords(place),
    rating: placeRating(place),
    featured: placeIsFeatured(place),
    players: placePlayers(place),
    keepDetails
  }
  return session && onTravel ? <BrowsablePlace place={place} card={card} onTravel={onTravel} signedRow={signedRow} /> : <SharedPlaceCard {...card} />
}

function BrowsablePlace({ place, card, onTravel, signedRow }: { place: DiscoverPlace; card: ComponentProps<typeof SharedPlaceCard>; onTravel: Travel; signedRow: boolean }): React.JSX.Element {
  const [reached, setReached] = useState(false)
  const actions = usePlaceActions(place, { readSigned: !signedRow && reached, readAccess: signedRow || reached, sharedAccess: true })
  const { access, counts, signingIn } = actions
  const jump = () => onTravel(place)
  return (
    <div onPointerEnter={() => setReached(true)} onFocus={() => setReached(true)}>
      <SharedPlaceCard
        {...card}
        access={cardAccess[access]}
        accessLabel={access === 'denied' ? 'Invited only' : undefined}
        rating={counts.likeRate === null ? undefined : counts.likeRate === undefined ? card.rating : Math.round(counts.likeRate * 100)}
        actions={<PlaceActionButtons actions={actions} toggle={styles.placeAction} share={styles.placeAction} />}
        jumpAction={canJumpToPlace(access) ? jump : undefined}
        jumpDisabled={signingIn}
        jumpAccessibleLabel={`Jump in to ${card.title}`}
        accessAction={access === 'password' && <PlaceJumpIn actions={actions} className={styles.placePassword} onJumpIn={jump} />}
      />
    </div>
  )
}
