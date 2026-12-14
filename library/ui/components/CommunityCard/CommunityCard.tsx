import type { AnchorHTMLAttributes, ComponentType, MouseEvent, ReactNode } from 'react'
import { GeneralPrivate, GeneralPublic } from '../../foundations/icons/general'
import { CardImage } from '../CardImage/CardImage'
import { Skeleton } from '../Skeleton/Skeleton'
import styles from './CommunityCard.module.css'

/** The router's link, passed in so the card opens its community under any router. */
export type CommunityCardLinkProps = AnchorHTMLAttributes<HTMLAnchorElement> & { href: string }
export type CommunityCardLinkComponent = ComponentType<CommunityCardLinkProps>

export type CommunityCardLabels = {
  public: string
  private: string
  /** The CTA's text, drawn upper case. */
  view: string
}

const DEFAULT_LABELS: CommunityCardLabels = { public: 'Public', private: 'Private', view: 'View' }

export type CommunityCardProps = {
  /** Figma "Loading": a skeleton in place of the card, marked busy. */
  loading?: boolean
  /** The name assistive technology reads for the loading card. */
  loadingLabel?: string
  name?: string
  /** The community's page. The whole card is the name link's target. */
  href?: string
  /** Runs on a click of the name link, before `href` is followed. */
  onOpen?: (event: MouseEvent<HTMLAnchorElement>) => void
  image?: string | null
  /** Loads the cover eagerly, for the first cards of a page. */
  priority?: boolean
  /** The owner's display name, under the community name. */
  ownerName?: string | null
  privacy?: 'public' | 'private' | null
  requestPending?: boolean
  /** Opens a host dialog. Use href for navigation. */
  openAction?: () => void
  openLabel?: string
  coverBadge?: ReactNode
  imageFallback?: ReactNode
  ownerAdornment?: ReactNode
  /** Host controls such as Join and invitation responses. */
  actions?: ReactNode
  /** Additional action next to the View control. */
  secondaryAction?: ReactNode
  viewIcon?: ReactNode
  /** The member count already formatted for the viewer, e.g. "1,340 members"; nothing shows without it. */
  membersLabel?: string
  /** Shown when hover or keyboard focus shrinks the cover. */
  description?: string | null
  labels?: CommunityCardLabels
  /** Renders `href` (a router link); a plain anchor without it. */
  linkComponent?: CommunityCardLinkComponent
  /** The name's heading level. */
  headingLevel?: 2 | 3 | 4 | 5 | 6
}

function Anchor(props: CommunityCardLinkProps) {
  return <a {...props} />
}

/**
 * A community in a grid: its cover, name, owner, privacy and member count, and a VIEW call to action.
 * Keyboard focus inside the card, and hover on a device that hovers from 768px, shrinks the cover and
 * reveals the description. The name is the card's link (its hit area covers the card); VIEW repeats it visually.
 */
export function CommunityCard({
  loading = false,
  loadingLabel = 'Loading',
  name = '',
  href,
  onOpen,
  openAction,
  openLabel,
  coverBadge,
  imageFallback,
  ownerAdornment,
  actions,
  secondaryAction,
  viewIcon,
  image,
  priority = false,
  ownerName,
  privacy = 'public',
  requestPending = false,
  membersLabel,
  description,
  labels = DEFAULT_LABELS,
  linkComponent: Link = Anchor,
  headingLevel = 3
}: CommunityCardProps) {
  if (loading) {
    return (
      <div
        className={styles.container}
        role="progressbar"
        aria-label={loadingLabel}
        aria-busy="true"
      >
        <div className={`${styles.card} ${styles.loading}`}>
          <Skeleton className={styles.skeletonCover} />
          <div className={styles.body}>
            <div className={styles.header}>
              <Skeleton className={styles.skeletonName} />
              <Skeleton className={styles.skeletonLine} />
            </div>
            <span className={styles.skeletonCTA} aria-hidden="true" />
          </div>
        </div>
      </div>
    )
  }
  const Heading = `h${headingLevel}` as const
  const PrivacyIcon = privacy === 'private' ? GeneralPrivate : GeneralPublic
  const about = description?.trim()
  const view = (
    <span className={styles.cta} aria-hidden="true">
      {viewIcon}
      {labels.view}
    </span>
  )
  return (
    <div className={styles.container}>
      <article
        className={styles.card}
        data-private-request={privacy === 'private' && !requestPending ? 'available' : undefined}
      >
        <div className={styles.media}>
          <CardImage
            className={styles.cover}
            src={image}
            alt=""
            priority={priority}
            fallback={imageFallback}
          />
          {coverBadge ? <div className={styles.coverBadge}>{coverBadge}</div> : null}
        </div>
        <div className={styles.body}>
          <div className={styles.header}>
            <Heading className={styles.name}>
              {href ? (
                <Link className={styles.link} href={href} onClick={onOpen} aria-label={openLabel}>
                  {name}
                </Link>
              ) : openAction ? (
                <button
                  className={styles.link}
                  type="button"
                  onClick={openAction}
                  aria-label={openLabel}
                >
                  {name}
                </button>
              ) : (
                name
              )}
            </Heading>
            {ownerName || ownerAdornment ? (
              <div className={styles.ownerRow}>
                {ownerName ? <p className={styles.owner}>{ownerName}</p> : null}
                {ownerAdornment}
              </div>
            ) : null}
            {privacy || membersLabel ? (
              <p className={styles.meta}>
                {privacy ? (
                  <span className={styles.privacy}>
                    <PrivacyIcon size={14} aria-hidden="true" />
                    {privacy === 'private' ? labels.private : labels.public}
                  </span>
                ) : null}
                {membersLabel ? <span className={styles.members}>{membersLabel}</span> : null}
              </p>
            ) : null}
          </div>
          {about ? (
            <div className={styles.description}>
              <p className={styles.descriptionText}>{about}</p>
            </div>
          ) : null}
          <div className={styles.actions}>
            {actions ?? view}
            {secondaryAction}
          </div>
        </div>
      </article>
    </div>
  )
}
