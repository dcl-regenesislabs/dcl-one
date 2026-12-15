import { useEffect, useRef, useState, type ReactNode, type MouseEvent } from 'react'
import { Button } from '../../../components/Button/Button'
import { JumpInCTA } from '../../../components/JumpInCTA/JumpInCTA'
import { Modal } from '../../../components/Modal/Modal'
import { PlaceRating, type PlaceRatingProps } from './PlaceRating'
import { PlaceShareMenu } from './PlaceShareMenu'
import dclLogo from '../assets/dcl-logo.svg'
import type { PlaceCardCreator } from './cards/types'
import { PlaceDetailPanel } from '../../../components/PlaceDetailPanel/PlaceDetailPanel'
import styles from './JumpInModal.module.css'

type JumpInModalPlace = {
  title: string
  image: string | null
  description?: string
  creator?: PlaceCardCreator
  coords?: string
  jumpHref?: string
  id?: string
  /** When opened in-place, copy the canonical detail URL instead of the listing URL. */
  shareUrl?: string
  live?: boolean
  liveName?: string | null
  users?: number
  visits?: number
  approval?: number | null
  favorites?: number
  updatedAt?: string | null
  parcels?: number
  categories?: readonly string[]
}

type JumpInModalLabels = {
  close: string
  jumpIn: string
  copied: string
}

type JumpInModalProps = {
  place: JumpInModalPlace
  labels: JumpInModalLabels
  onClose: () => void
  pageContent?: boolean
  viewerActions?: PlaceRatingProps
  rating?: ReactNode
  onCreator?: () => void
  retryTravel?: () => void
  children?: ReactNode
  /** Call `preventDefault()` to launch another way than following the link. */
  onJumpIn?: (event: MouseEvent<HTMLAnchorElement>) => void
}

const COPIED_MS = 2000

export const placesNumber = new Intl.NumberFormat('en-US', {
  notation: 'compact',
  maximumFractionDigits: 1
})
const placesDate = new Intl.DateTimeFormat('en-GB', {
  day: '2-digit',
  month: '2-digit',
  year: 'numeric',
  timeZone: 'UTC'
})

function JumpInModal({
  place,
  labels,
  onClose,
  onJumpIn,
  viewerActions,
  rating,
  onCreator,
  retryTravel,
  children,
  pageContent
}: JumpInModalProps) {
  const [copied, setCopied] = useState(false)
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  useEffect(() => () => clearTimeout(timer.current), [])

  const copy = () => {
    // An insecure context or a denied permission shows nothing rather than claiming a copy.
    navigator.clipboard
      ?.writeText(place.shareUrl ?? window.location.href)
      .then(() => {
        setCopied(true)
        clearTimeout(timer.current)
        timer.current = setTimeout(() => setCopied(false), COPIED_MS)
      })
      .catch(() => undefined)
  }

  const avatar = place.creator?.foundation ? dclLogo : place.creator?.avatarUrl
  const updated = place.updatedAt ? Date.parse(place.updatedAt) : NaN
  return (
    <Modal
      layout="detail"
      pageContent={pageContent}
      title={place.title}
      className={styles.dialog}
      closeLabel={labels.close}
      mobileBackLabel="Back to Places"
      onClose={onClose}
      image={
        <PlaceDetailPanel
          title={place.title}
          image={place.image}
          description={place.description}
          live={place.live}
          liveName={place.liveName}
          online={place.users}
          categoryIds={place.categories}
          visits={place.visits != null ? placesNumber.format(place.visits) : undefined}
          likeRate={place.approval === undefined ? undefined : `${place.approval ?? '-'}%`}
          favorites={place.favorites != null ? placesNumber.format(place.favorites) : undefined}
          parcels={place.parcels}
          updated={Number.isFinite(updated) ? placesDate.format(updated) : undefined}
          location={place.coords}
          creator={
            place.creator && (
              <p className={styles.creatorRow} style={{ color: place.creator.avatarBackground }}>
                {avatar && <img className={styles.avatar} src={avatar} alt="" />}
                <span>created by</span>
                {onCreator ? (
                  <Button variant="inline" onClick={onCreator}>
                    {place.creator.name}
                  </Button>
                ) : (
                  <b>{place.creator.name}</b>
                )}
              </p>
            )
          }
          actions={
            <>
              {rating ??
                (place.id && viewerActions && (
                  <PlaceRating place={{ id: place.id }} {...viewerActions} />
                ))}
              <span className={styles.copyWrap}>
                <PlaceShareMenu
                  title={place.title}
                  url={() => place.shareUrl ?? window.location.href}
                  onCopy={copy}
                />
                <span role="status" className={copied ? styles.copied : styles.visuallyHidden}>
                  {copied ? labels.copied : ''}
                </span>
              </span>
            </>
          }
          travel={
            place.jumpHref ? (
              <JumpInCTA size="xl" href={place.jumpHref} onClick={onJumpIn} label={labels.jumpIn} />
            ) : (
              retryTravel && <JumpInCTA size="xl" onClick={retryTravel} label={labels.jumpIn} />
            )
          }
        >
          {children}
        </PlaceDetailPanel>
      }
    />
  )
}

export { JumpInModal }
export type { JumpInModalLabels, JumpInModalPlace, JumpInModalProps }
