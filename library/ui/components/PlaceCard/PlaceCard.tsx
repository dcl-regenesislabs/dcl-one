import type { ComponentType, CSSProperties, MouseEvent, ReactNode } from 'react'
import { preload } from 'react-dom'
import { GeneralLike, GeneralLock } from '../../foundations/icons/general'
import { JumpInCTA } from '../JumpInCTA/JumpInCTA'
import { ProfilePic } from '../ProfilePic/ProfilePic'
import { Skeleton } from '../Skeleton/Skeleton'
import styles from './PlaceCard.module.css'

/** The router's link, passed in so the card renders under any router. */
export type PlaceCardLinkProps = {
  to: string
  className?: string
  onClick?: (event: MouseEvent<HTMLAnchorElement>) => void
  children?: ReactNode
}
export type PlaceCardLink = ComponentType<PlaceCardLinkProps>

/** The credited creator. `profileHref` makes the name a link to their profile. */
export type PlaceCardCreator = {
  name?: string
  avatar?: string
  /** The avatar's background colour, behind a transparent face. */
  avatarBackground?: string
  fallbackInitial?: boolean
  profileHref?: string
}

export type PlaceCardProps = {
  /**
   * `grid` is the Explore grid's card; `live` is the Live Now rail's card (decentraland.org's
   * LiveEventCard): a taller cover, the creator without coordinates, and on a phone JUMP IN under it.
   */
  variant?: 'grid' | 'live'
  /** The grid card's Web or Explorer proportions. */
  product?: 'web' | 'explorer'
  /** The host’s travel permission. The grid also reflects it in the title and access controls. */
  access?: 'public' | 'private' | 'no-access' | 'password'
  /** Grid only. Localized restriction text, shown in place of travel for invite-only cards. */
  accessLabel?: string
  /** Grid only. The action that starts the host's password flow. */
  accessAction?: ReactNode
  /** A busy skeleton. Grid feeds with action and travel rows can reserve their full footprint. */
  loading?: boolean | 'with-actions'
  /** The name assistive technology reads for the loading card. */
  loadingLabel?: string
  title?: string
  titleHeading?: 'h2' | 'h3' | 'h4'
  /** The place page the title opens. The whole card is the title link's target. Without it the title is text. */
  href?: string
  /** Destination for the Jump In link. A host can supply jumpAction to travel without a link. */
  jumpHref?: string
  /** A host action when the card has no navigation link. */
  openAction?: () => void
  /** A host travel action when JUMP IN has no link. */
  jumpAction?: () => void
  jumpDisabled?: boolean
  jumpAccessibleLabel?: string
  image?: string
  /** Load an offscreen grid cover only when it nears the viewport. */
  lazyCover?: boolean
  /** Fetches the cover early and at high priority, for the card that is the page's largest paint. */
  priority?: boolean
  players?: number
  /** Show the presence count; by default only when someone is in the place. */
  showPlayers?: boolean
  /** Names the presence count for assistive technology, e.g. "12 online"; the bare number without it. */
  playersLabel?: string
  live?: boolean
  /** The LIVE badge's text. */
  liveLabel?: string
  /** The running event's name, shown as the LIVE badge's tooltip. */
  liveEventName?: string
  featured?: boolean
  featuredLabel?: string
  /** The parcel coordinates, as `x,y`. */
  coords?: string
  /** The place's endorsement percentage, when known. */
  rating?: number
  /** Grid only. Connected friends supplied by the host. */
  friends?: ReactNode
  /** Grid only. Secondary actions supplied by the host. */
  actions?: ReactNode
  /**
   * Grid only. Keep the creator, rating and coordinates shown while hover or focus reveals the
   * actions and JUMP IN, which open beneath them as the cover gives up their room.
   */
  keepDetails?: boolean
  creator?: PlaceCardCreator
  /** The word before the creator's name. */
  byLabel?: string
  jumpLabel?: string
  Link?: PlaceCardLink
  /** Runs on a click of the title link, before `href` is followed, e.g. to open the place in place. */
  onOpen?: (event: MouseEvent<HTMLAnchorElement>) => void
  /** Runs on a click of JUMP IN, before `jumpHref` is followed, e.g. to launch a native app instead. */
  onJumpIn?: (event: MouseEvent<HTMLAnchorElement>) => void
}

function Anchor({ to, className, onClick, children }: PlaceCardLinkProps) {
  return (
    <a className={className} href={to} onClick={onClick}>
      {children}
    </a>
  )
}

/**
 * The cover as the `--cover` custom property the module paints. The quote, the backslash and the three
 * characters that end a CSS string (line feed, carriage return, form feed) are percent-encoded.
 */
function coverStyle(image: string): CSSProperties {
  return { '--cover': `url("${image.replace(/["\\\n\r\f]/g, encodeURIComponent)}")` } as CSSProperties
}

/**
 * A place in a grid: the cover with its LIVE, presence and Featured badges, then the title, the
 * creator and the coordinates. Hover or keyboard focus inside the card swaps the details for JUMP IN.
 * The title is the card's link (its hit area covers the card); the creator and JUMP IN stay separate
 * links above it.
 */
export function PlaceCard({
  variant = 'grid',
  product = 'web',
  access = 'public',
  accessLabel,
  accessAction,
  loading = false,
  loadingLabel = 'Loading',
  title = '',
  titleHeading,
  href,
  jumpHref,
  openAction,
  jumpAction,
  jumpDisabled,
  jumpAccessibleLabel,
  image,
  lazyCover = false,
  priority = false,
  players = 0,
  showPlayers = players > 0,
  playersLabel,
  live = false,
  liveLabel = 'LIVE',
  liveEventName,
  featured = false,
  featuredLabel = 'Featured',
  coords,
  rating,
  friends,
  actions,
  keepDetails = false,
  creator,
  byLabel = 'By',
  jumpLabel = 'Jump in',
  Link = Anchor,
  onOpen,
  onJumpIn
}: PlaceCardProps) {
  // The cover is a CSS background, so it has no <img> to mark eager; a high-priority preload stands in.
  if (priority && image && !loading) preload(image, { as: 'image', fetchPriority: 'high' })
  const gridClass = [styles.card, product === 'explorer' && styles.explorer, keepDetails && styles.keepDetails].filter(Boolean).join(' ')
  if (loading) {
    return (
      <div className={styles.container} role="progressbar" aria-label={loadingLabel} aria-busy="true">
        <div className={variant === 'live' ? styles.card : gridClass}>
          {variant === 'live' ? (
            <Skeleton className={styles.liveSkeleton} />
          ) : loading === 'with-actions' ? (
            <>
              <Skeleton className={styles.media} />
              <div className={styles.body} aria-hidden="true">
                <div className={`${styles.title} ${styles.loadingHeading}`}>
                  <Skeleton className={styles.skeletonTitle} />
                </div>
                <div className={styles.swap}>
                  <div className={styles.meta}>
                    <Skeleton className={styles.skeletonMeta} />
                  </div>
                  <div className={styles.reveal}>
                    <div className={styles.actions}>
                      <Skeleton className={styles.loadingActions} />
                    </div>
                    <Skeleton className={styles.jump} />
                  </div>
                </div>
              </div>
            </>
          ) : (
            <>
              <Skeleton className={styles.skeleton} />
              <div className={styles.skeletonBody} aria-hidden="true">
                <Skeleton className={styles.skeletonTitle} />
                <Skeleton className={styles.skeletonMeta} />
              </div>
            </>
          )}
        </div>
      </div>
    )
  }
  const badges = { players, showPlayers, playersLabel, live, liveLabel, liveEventName, featured, featuredLabel }
  const cover = image ? coverStyle(image) : undefined
  const heading = { title, href, Link, onOpen, openAction, heading: titleHeading }
  const travel = (access === 'public' || access === 'private') && (jumpHref || jumpAction)
  const unlock = access === 'password' ? accessAction : undefined
  const inviteOnly = access === 'no-access' ? accessLabel?.trim() || 'Invited only' : undefined
  const jump = {
    href: jumpHref,
    action: jumpAction,
    disabled: jumpDisabled,
    accessibleLabel: jumpAccessibleLabel,
    label: jumpLabel,
    onClick: onJumpIn
  }
  if (variant === 'live') {
    return (
      <div className={styles.container}>
        <div className={styles.liveCard}>
          <div className={styles.liveMedia} style={cover}>
            <Badges {...badges} medalClassName={styles.liveMedal} />
          </div>
          <div className={styles.liveBar}>
            <Title {...heading} className={styles.liveTitle} />
            <div className={styles.liveSwap}>
              <div className={styles.liveBy}>
                {creator?.name && (
                  <>
                    {(creator.avatar || creator.fallbackInitial) && <Avatar creator={creator} className={styles.liveAvatar} />}
                    <By creator={creator} label={byLabel} className={styles.liveByText} />
                  </>
                )}
              </div>
              {travel && <Jump {...jump} className={styles.liveJump} glyphClassName={styles.liveJumpGlyph} />}
            </div>
          </div>
        </div>
      </div>
    )
  }
  return (
    <div className={styles.container}>
      <div className={gridClass} data-access={access}>
        <div className={styles.media}>
          {image && lazyCover && !priority ? (
            <img className={styles.cover} src={image} alt="" loading="lazy" draggable={false} />
          ) : (
            <div className={styles.cover} style={cover} />
          )}
          <Badges {...badges} friends={friends} medalClassName={styles.medal} />
          {accessLabel && !inviteOnly && (
            <span className={styles.accessBadge}>
              <GeneralLock size={14} aria-hidden="true" />
              {accessLabel}
            </span>
          )}
        </div>
        <div className={styles.body}>
          <Title {...heading} locked={access !== 'public'} className={styles.title} />
          <div className={styles.swap}>
            <div className={styles.meta}>
              <div className={styles.creator}>
                {product === 'web' && creator && (creator.avatar || creator.fallbackInitial) && <Avatar creator={creator} className={styles.avatar} />}
                {creator?.name && <By creator={creator} label={product === 'web' ? byLabel : ''} className={styles.by} />}
              </div>
              <div className={styles.stats}>
                {rating !== undefined && Number.isFinite(rating) && (
                  <span className={styles.rating}>
                    <GeneralLike size={14} aria-hidden="true" />
                    {rating}%
                  </span>
                )}
                {coords && (
                  <span className={styles.location}>
                    <PinGlyph />
                    {coords}
                  </span>
                )}
              </div>
            </div>
            {(actions || travel || unlock || inviteOnly) && (
              <div className={styles.reveal}>
                {actions && <div className={styles.actions}>{actions}</div>}
                {travel && (
                  jumpHref && !jumpDisabled ? (
                    <JumpInCTA className={styles.jump} size="lg" label={jumpLabel} aria-label={jumpAccessibleLabel} href={jumpHref} onClick={onJumpIn} />
                  ) : (
                    <JumpInCTA className={styles.jump} size="lg" label={jumpLabel} aria-label={jumpAccessibleLabel} disabled={jumpDisabled} onClick={jumpAction} />
                  )
                )}
                {unlock && <div className={styles.unlock}>{unlock}</div>}
                {inviteOnly && <span className={styles.inviteOnly}>{inviteOnly}</span>}
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  )
}

/** The title of both variants: the card's link when the place page is known, text when it is not. */
function Title({
  title,
  href,
  Link,
  onOpen,
  openAction,
  heading,
  locked,
  className
}: {
  title: string
  href: string | undefined
  Link: PlaceCardLink
  onOpen: ((event: MouseEvent<HTMLAnchorElement>) => void) | undefined
  openAction: (() => void) | undefined
  heading?: PlaceCardProps['titleHeading']
  locked?: boolean
  className: string | undefined
}) {
  const Heading = heading ?? 'p'
  return (
    <Heading className={className}>
      {locked && (
        <svg className={styles.titleLock} width="16" height="16" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
          <path className={styles.lockFilled} fillRule="evenodd" d="M13.9101 1C15.5335 1.00005 16.869 2.14833 17.0298 3.62063L17.0459 3.92013V8.33278H17.4425C19.4071 8.33301 20.9998 9.81609 21 11.6456V19.6855C21 21.5152 19.4072 22.9998 17.4425 23H6.55747C4.59271 22.9998 3 21.5152 3 19.6855L3 11.6456C3.00017 9.81604 4.59281 8.33293 6.55747 8.33278H7.081V3.92013C7.081 2.30758 8.48524 1.0004 10.2168 1L13.9101 1ZM14.7963 3.92013L14.7784 3.75374C14.696 3.37763 14.3383 3.09489 13.9101 3.09484H10.2168C9.72788 3.09524 9.33234 3.46474 9.33234 3.92013V8.33278H14.7963V3.92013Z" />
          <path className={styles.lockOutline} d="M17.8333 8.66667H16.881V6.7619C16.881 4.13333 14.7476 2 12.119 2C9.49048 2 7.35714 4.13333 7.35714 6.7619V8.66667H6.40476C5.35714 8.66667 4.5 9.52381 4.5 10.5714V20.0952C4.5 21.1429 5.35714 22 6.40476 22H17.8333C18.881 22 19.7381 21.1429 19.7381 20.0952V10.5714C19.7381 9.52381 18.881 8.66667 17.8333 8.66667ZM9.2619 6.7619C9.2619 5.18095 10.5381 3.90476 12.119 3.90476C13.7 3.90476 14.9762 5.18095 14.9762 6.7619V8.66667H9.2619V6.7619ZM16.881 20.0952H7.35714C6.83333 20.0952 6.40476 19.6667 6.40476 19.1429V11.5238C6.40476 11 6.83333 10.5714 7.35714 10.5714H16.881C17.4048 10.5714 17.8333 11 17.8333 11.5238V19.1429C17.8333 19.6667 17.4048 20.0952 16.881 20.0952Z M13.6667 15.3333C13.6667 16.2538 12.9205 17 12 17C11.0795 17 10.3333 16.2538 10.3333 15.3333C10.3333 14.4129 11.0795 13.6667 12 13.6667C12.9205 13.6667 13.6667 14.4129 13.6667 15.3333Z" />
        </svg>
      )}
      {href ? (
        <Link className={styles.link} to={href} onClick={onOpen}>
          {title}
        </Link>
      ) : openAction ? (
        <button type="button" className={styles.link} onClick={openAction}>{title}</button>
      ) : (
        title
      )}
    </Heading>
  )
}

/** The live rail's travel control scales with the cover and replaces the creator row on desktop. */
function Jump({
  href,
  action,
  disabled,
  accessibleLabel,
  label,
  onClick,
  className,
  glyphClassName
}: {
  href?: string
  action?: () => void
  disabled?: boolean
  accessibleLabel?: string
  label: string
  onClick?: (event: MouseEvent<HTMLAnchorElement>) => void
  className: string | undefined
  glyphClassName: string | undefined
}) {
  const content = <>{label}<JumpInGlyph className={glyphClassName} /></>
  if (href && !disabled) {
    return <a className={className} href={href} aria-label={accessibleLabel} onClick={onClick}>{content}</a>
  }
  return <button type="button" className={className} aria-label={accessibleLabel} onClick={action} disabled={disabled}>{content}</button>
}

function Badges({
  players,
  showPlayers,
  playersLabel,
  live,
  liveLabel,
  liveEventName,
  featured,
  featuredLabel,
  friends,
  medalClassName
}: Pick<
  Required<PlaceCardProps>,
  'players' | 'showPlayers' | 'live' | 'liveLabel' | 'featured' | 'featuredLabel'
> & {
  playersLabel?: string
  liveEventName?: string
  friends?: ReactNode
  medalClassName: string | undefined
}) {
  return (
    <div className={styles.topRow}>
      <div className={styles.group}>
        {live && (
          <div className={styles.live} title={liveEventName}>
            <Icon d={SENSORS} name="SensorsRoundedIcon" />
            {liveLabel}
          </div>
        )}
        {showPlayers && (
          <div className={styles.count} role={playersLabel ? 'img' : undefined} aria-label={playersLabel}>
            <div className={styles.dot} />
            <Icon d={PERSON} name="PermIdentityRoundedIcon" />
            {playersLabel ? (
              <>
                <span aria-hidden="true">{players}</span>
                <span className={styles.visuallyHidden}>{playersLabel}</span>
              </>
            ) : (
              players
            )}
          </div>
        )}
        {friends && <div className={styles.friends}>{friends}</div>}
      </div>
      {featured && (
        <div className={styles.featured}>
          <MedalGlyph className={medalClassName} />
          {featuredLabel}
        </div>
      )}
    </div>
  )
}

type CreatorProps = { creator: PlaceCardCreator; className: string | undefined }

function Avatar({ creator, className }: CreatorProps) {
  if (creator.fallbackInitial && creator.name) {
    return (
      <ProfilePic
        className={className}
        name={creator.name}
        src={creator.avatar}
        nameColor={creator.avatarBackground}
        size={24}
        alt=""
        loading="lazy"
      />
    )
  }
  return (
    <img
      className={className}
      src={creator.avatar}
      alt=""
      loading="lazy"
      style={{ '--avatar-bg': creator.avatarBackground } as CSSProperties}
    />
  )
}

function By({ creator, label, className }: CreatorProps & { label: string }) {
  return (
    <p className={className}>
      {label}{' '}
      {creator.profileHref ? (
        <a className={styles.nameLink} href={creator.profileHref}>
          {creator.name}
        </a>
      ) : (
        <span className={styles.name}>{creator.name}</span>
      )}
    </p>
  )
}

// from: @mui/icons-material PermIdentityRounded and SensorsRounded (the badges' icons on decentraland.org)
const PERSON =
  'M12 12c2.21 0 4-1.79 4-4s-1.79-4-4-4-4 1.79-4 4 1.79 4 4 4m0-6c1.1 0 2 .9 2 2s-.9 2-2 2-2-.9-2-2 .9-2 2-2m0 7c-2.67 0-8 1.34-8 4v2c0 .55.45 1 1 1h14c.55 0 1-.45 1-1v-2c0-2.66-5.33-4-8-4m6 5H6v-.99c.2-.72 3.3-2.01 6-2.01s5.8 1.29 6 2z'
const SENSORS =
  'M8.54 8.54c.35.35.37.88.1 1.29C8.24 10.45 8 11.2 8 12c0 .8.24 1.55.64 2.17.27.41.24.95-.11 1.29-.43.43-1.17.4-1.51-.11C6.38 14.4 6 13.24 6 12c0-1.21.36-2.33.97-3.28.36-.54 1.11-.64 1.57-.18m6.92 6.92c.43.43 1.17.4 1.51-.11C17.62 14.4 18 13.24 18 12c0-1.24-.38-2.4-1.03-3.36-.34-.5-1.08-.54-1.51-.11-.35.35-.37.88-.11 1.29.41.63.65 1.38.65 2.18 0 .8-.24 1.55-.64 2.17-.27.41-.24.95.1 1.29M12 10c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2m6.32 8.32c.42.42 1.12.39 1.5-.08C21.18 16.53 22 14.36 22 12s-.82-4.53-2.18-6.24c-.37-.47-1.07-.5-1.5-.08-.36.36-.4.92-.08 1.32 1.1 1.37 1.76 3.11 1.76 5s-.66 3.63-1.76 5c-.32.39-.28.96.08 1.32M5.68 5.68c-.42-.42-1.12-.39-1.5.08C2.82 7.47 2 9.64 2 12s.82 4.53 2.18 6.24c.37.47 1.07.5 1.5.08.36-.36.4-.92.08-1.32C4.66 15.63 4 13.89 4 12s.66-3.63 1.76-5c.32-.39.28-.96-.08-1.32'

/** The icon keeps its MUI test id so the card pairs element for element with decentraland.org's. */
function Icon({ d, name }: { d: string; name: string }) {
  return (
    <svg
      className={styles.icon}
      viewBox="0 0 24 24"
      aria-hidden="true"
      focusable="false"
      data-testid={name}
    >
      <path d={d} />
    </svg>
  )
}

// from: decentraland.org's Places card glyphs (sites@17b3535a src/components/places/_shared/CardIcons.tsx), paths verbatim.
// The jump glyph here and the icon of JumpInCTA are two drawings on the reference: this one has a filled square
// in a 24.87 px box, that one an open frame in a 24 px box.
function MedalGlyph({ className }: { className: string | undefined }) {
  return (
    <svg className={[styles.glyph, className].filter(Boolean).join(' ')} aria-hidden="true" focusable="false" viewBox="0 0 12 14" fill="none">
      <path d="M1.70573 8.60973C2.65715 9.71845 4.02892 10.4545 5.57266 10.5702C5.57069 10.5747 5.56812 10.5793 5.56585 10.5838L3.91221 13.8646C3.82445 14.0387 3.57919 14.0467 3.48104 13.8782L2.48145 12.1608C2.43368 12.0787 2.34327 12.0317 2.24883 12.0398L0.26719 12.2096C0.07458 12.2261 -0.0608893 12.0235 0.0277572 11.8514L1.70573 8.60973Z" />
      <path d="M11.9721 11.8514C12.0608 12.0234 11.9261 12.2257 11.7337 12.2096L9.75203 12.0398C9.6575 12.0316 9.56624 12.0786 9.51843 12.1608L8.51885 13.8782C8.42065 14.0465 8.17542 14.0387 8.08768 13.8646L6.43404 10.5838C6.4318 10.5794 6.43014 10.5747 6.4282 10.5702C7.972 10.4545 9.34374 9.71857 10.2951 8.60973L11.9721 11.8514Z" />
      <path fillRule="evenodd" clipRule="evenodd" d="M5.99994 0C8.70388 0 10.8964 2.19753 10.8966 4.90842C10.8966 7.61953 8.70404 9.81781 5.99994 9.81781C3.29598 9.81766 1.10423 7.61943 1.10423 4.90842C1.10449 2.19762 3.29614 0.000150887 5.99994 0ZM6.21699 2.22489C6.12476 2.05002 5.875 2.04987 5.7829 2.22489L5.11229 3.49932C5.07673 3.5667 5.01203 3.61416 4.9371 3.62715L3.52094 3.87209C3.32669 3.90604 3.24927 4.14492 3.38663 4.28681L4.38815 5.31924C4.44118 5.37394 4.46608 5.45061 4.45531 5.52612L4.25092 6.95278C4.22321 7.14842 4.42528 7.29554 4.60228 7.20844L5.89191 6.5722C5.9602 6.53861 6.04069 6.53855 6.10895 6.5722L7.39761 7.20844C7.57464 7.29572 7.77761 7.14846 7.74994 6.95278L7.54458 5.52612C7.53384 5.45064 7.55873 5.37392 7.61173 5.31924L8.61326 4.28681C8.75088 4.14485 8.6735 3.90584 8.47895 3.87209L7.06279 3.62715C6.98794 3.61404 6.92307 3.5667 6.8876 3.49932L6.21699 2.22489Z" />
    </svg>
  )
}

function PinGlyph() {
  return (
    <svg className={[styles.glyph, styles.pin].filter(Boolean).join(' ')} aria-hidden="true" focusable="false" viewBox="0 0 15 15" fill="none">
      <path fillRule="evenodd" clipRule="evenodd" d="M11.082 10.394C10.3068 11.565 9.41232 12.6461 8.90834 13.2307C8.21939 14.0298 6.99075 14.0298 6.3018 13.2307C5.79782 12.6461 4.90333 11.565 4.12816 10.394C3.74091 9.80902 3.36728 9.1775 3.08668 8.55678C2.81567 7.95727 2.58267 7.26354 2.58267 6.58317C2.58267 3.79361 4.81361 1.5 7.60507 1.5C10.3965 1.5 12.6275 3.79361 12.6275 6.58317C12.6275 7.26354 12.3945 7.95727 12.1235 8.55678C11.8429 9.1775 11.4692 9.80902 11.082 10.394ZM8.00374 12.4508C7.79124 12.6973 7.4189 12.6973 7.2064 12.4508C6.22605 11.3137 3.77702 8.30103 3.77702 6.58317C3.77702 4.43544 5.4909 2.69436 7.60507 2.69436C9.71924 2.69436 11.4331 4.43544 11.4331 6.58317C11.4331 8.30103 8.98409 11.3137 8.00374 12.4508Z" />
      <path fillRule="evenodd" clipRule="evenodd" d="M7.6043 7.95758C8.35176 7.95758 8.9577 7.34202 8.9577 6.58269C8.9577 5.82336 8.35176 5.20781 7.6043 5.20781C6.85683 5.20781 6.25089 5.82336 6.25089 6.58269C6.25089 7.34202 6.85683 7.95758 7.6043 7.95758Z" />
    </svg>
  )
}

function JumpInGlyph({ className }: { className: string | undefined }) {
  return (
    <svg
      className={[styles.glyph, className].filter(Boolean).join(' ')}
      aria-hidden="true"
      focusable="false"
      viewBox="0 0 24.8735 24.8735"
      fill="none"
    >
      <rect className={styles.jumpGlyphFill} width="24.8735" height="24.8735" rx="8.29118" />
      <rect
        className={styles.jumpGlyphEdge}
        x="0.777298"
        y="0.777298"
        width="23.3189"
        height="23.3189"
        rx="7.51388"
        strokeOpacity="0.3"
        strokeWidth="1.5546"
      />
      <path className={styles.jumpGlyphArrow} d="M18.9554 11.031L14.1081 6.1861C13.244 5.32244 11.7898 5.93332 11.7898 7.15508V8.75601C11.7476 8.75601 11.7265 8.75601 11.6844 8.75601H7.08641C6.30662 8.75601 5.67436 9.36689 5.67436 10.1463V13.8326C5.67436 14.612 6.30662 15.244 7.08641 15.244H11.6633C11.7055 15.244 11.7265 15.244 11.7687 15.244V16.8449C11.7687 18.0667 13.244 18.6776 14.087 17.8139L18.9343 12.969C19.4823 12.4213 19.4823 11.5576 18.9554 11.031Z" />
    </svg>
  )
}
