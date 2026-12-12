import { useState } from 'react'
import addToCalendar from '../../assets/lobby/add-to-calendar-icn.png'
import defaultPlace from '../../assets/map/panel/default-place.png'
import defaultProfile from '../../assets/lobby/default-profile-thumbnail.png'
import defaultCommunity from '../../assets/lobby/thumbnail-default.png'
import homeIcon from '../../assets/lobby/home-icon.png'
import jumpIn from '../../assets/map/panel/jump-in.png'
import liveIcon from '../../assets/map/panel/live.png'
import locationIcon from '../../assets/lobby/location-icn.png'
import playersIcon from '../../assets/map/panel/players.png'
import privateIcon from '../../assets/lobby/private-icn.png'
import publicIcon from '../../assets/lobby/public-icn.png'
import reminderOff from '../../assets/map/panel/reminder-off.png'
import reminderOn from '../../assets/map/panel/reminder-on.png'
import shareIcon from '../../assets/map/panel/share.png'
import timeIcon from '../../assets/lobby/time-icn.png'
import verifiedIcon from '../../assets/lobby/icon-verified.png'
import { CardActionButton, JumpInCTA, MaskIcon } from '@dcl/one-ui'
import { Avatar } from '../../design'
import { useCreatorName } from '../places/useCreatorName'
import styles from './LobbyCards.module.css'

const cx = (...names: Array<string | false | null | undefined>): string => names.filter(Boolean).join(' ')

function Thumb({ src, fallback, className }: { src: string | null | undefined; fallback: string; className: string }): React.JSX.Element {
  const [loaded, setLoaded] = useState<string | null>(null)
  const [failed, setFailed] = useState<string | null>(null)
  const url = src && src !== failed ? src : fallback
  const waiting = src != null && src !== '' && src !== failed && loaded !== src
  return (
    <span className={className}>
      <img className={styles.thumbImage} src={url} alt="" draggable={false} onLoad={() => setLoaded(url)} onError={() => src && setFailed(src)} />
      <span className={cx(styles.thumbSkeleton, waiting && styles.thumbSkeletonShown)} aria-hidden="true" />
    </span>
  )
}

/** Hidden at 0. */
function OnlineBadge({ count, className }: { count: number | null | undefined; className?: string }): React.JSX.Element | null {
  if (count == null || count <= 0) return null
  return (
    <span className={cx(styles.online, className)}>
      <span className={styles.onlineDot} />
      <MaskIcon src={playersIcon} size={16} className={styles.onlineIcon} />
      <span className={styles.onlineCount}>{count}</span>
    </span>
  )
}

/** A profile picture in the lobby, on the name colour and framed a fifth of the way to white: the default thumbnail
 *  when there is no picture, and the initial while the picture fails to load, retried as the HUD's Avatar does. The
 *  name is always shown beside it, so assistive tech skips it. */
export function LobbyPicture({
  name,
  color,
  picture,
  size,
  className,
  onMouseMove,
  onMouseLeave
}: {
  name: string
  color: string
  picture: string | null | undefined
  size: number
  className: string
  onMouseMove?: (e: React.MouseEvent) => void
  onMouseLeave?: () => void
}): React.JSX.Element {
  return (
    <Avatar
      src={picture || defaultProfile}
      name={name}
      alt=""
      aria-hidden="true"
      color={color}
      size={size}
      className={className}
      style={{ borderColor: `color-mix(in srgb, ${color} 80%, white)` }}
      onMouseMove={onMouseMove}
      onMouseLeave={onMouseLeave}
    />
  )
}

export interface ConnectedFriend {
  address: string
  name: string
  color: string
  picture?: string | null
}

const MAX_FRIEND_PICTURES = 3

export function ConnectedFriends({ friends, onHover }: { friends: ConnectedFriend[]; onHover?: (friend: ConnectedFriend | null, e?: React.MouseEvent) => void }): React.JSX.Element | null {
  if (friends.length === 0) return null
  const shown = friends.slice(0, MAX_FRIEND_PICTURES)
  const more = friends.length - shown.length
  return (
    <span className={styles.friendsRow} aria-label={`${friends.length} ${friends.length === 1 ? 'friend' : 'friends'} here`}>
      {shown.map((f, i) => (
        <LobbyPicture
          key={f.address}
          name={f.name}
          color={f.color}
          picture={f.picture}
          size={26}
          className={cx(styles.friendPicture, i > 0 && styles.overlapping)}
          onMouseMove={(e) => onHover?.(f, e)}
          onMouseLeave={() => onHover?.(null)}
        />
      ))}
      {more > 0 && <span className={cx(styles.friendsOverflow, styles.overlapping)}>+{more}</span>}
    </span>
  )
}

function JumpInButton({ size, className, disabled, onClick, label }: { size: 'large' | 'small'; className: string; disabled?: boolean; onClick: () => void; label: string }): React.JSX.Element {
  return (
    <JumpInCTA
      appearance="hud"
      size={size === 'large' ? 'xl' : 'md'}
      className={cx(styles.jumpIn, className)}
      disabled={disabled}
      aria-label={label}
      label="JUMP IN"
      icon={<MaskIcon src={jumpIn} size={size === 'large' ? 24 : 22} />}
      onClick={(e) => {
        e.stopPropagation()
        onClick()
      }}
    />
  )
}

export function LandingCard({
  title,
  image,
  online,
  friends,
  canOpen,
  disabled,
  onOpen,
  onJumpIn,
  onFriendHover
}: {
  title: string
  image: string | null
  online: number | null
  friends: ConnectedFriend[]
  /** The place is known (not an offline stand-in): the card opens it. */
  canOpen: boolean
  disabled: boolean
  onOpen: () => void
  onJumpIn: () => void
  onFriendHover?: (friend: ConnectedFriend | null, e?: React.MouseEvent) => void
}): React.JSX.Element {
  return (
    <div className={cx(styles.landing, !canOpen && styles.static)}>
      <span className={styles.outline} aria-hidden="true" />
      <div className={styles.landingBody}>
        <Thumb src={image} fallback={defaultPlace} className={styles.landingThumb} />
        <span className={cx(styles.gradient, styles.landingGradient)} />
        {canOpen && <button type="button" className={styles.cover} aria-label={`Open ${title}`} onClick={onOpen} />}
        <span className={cx(styles.badges, styles.landingBadges)}>
          <OnlineBadge count={online} />
          <ConnectedFriends friends={friends} onHover={onFriendHover} />
        </span>
        <span className={styles.landingFooter}>
          <MaskIcon src={homeIcon} size={24} className={styles.homeIcon} />
          <span className={styles.landingTitle}>{title}</span>
        </span>
        <JumpInButton size="large" className={styles.landingJumpIn} disabled={disabled} onClick={onJumpIn} label="Jump In" />
      </div>
    </div>
  )
}

export function PlaceCard({
  title,
  creator,
  image,
  online,
  friends,
  narrow,
  disabled,
  onOpen,
  onJumpIn,
  onFriendHover
}: {
  title: string
  creator: string | null
  image: string | null
  online: number | null
  friends: ConnectedFriend[]
  narrow?: boolean
  disabled: boolean
  onOpen: () => void
  onJumpIn: () => void
  onFriendHover?: (friend: ConnectedFriend | null, e?: React.MouseEvent) => void
}): React.JSX.Element {
  const creatorName = useCreatorName(creator)
  return (
    <div className={cx(styles.place, narrow && styles.narrow)}>
      <Thumb src={image} fallback={defaultPlace} className={styles.zoomThumb} />
      <span className={cx(styles.gradient, styles.placeGradient)} />
      <button type="button" className={styles.cover} aria-label={`Open ${title}`} onClick={onOpen} />
      <span className={cx(styles.badges, styles.placeBadges)}>
        <OnlineBadge count={online} />
        <ConnectedFriends friends={friends} onHover={onFriendHover} />
      </span>
      <span className={styles.placeFooter}>
        <span className={styles.placeTitle}>{title}</span>
        {creatorName && <span className={styles.placeCreator}>{creatorName}</span>}
      </span>
      <JumpInButton size="small" className={styles.placeJumpIn} disabled={disabled} onClick={onJumpIn} label={`Jump in to ${title}`} />
    </div>
  )
}

export function LiveEventCard({
  title,
  host,
  image,
  attendees,
  friends,
  disabled,
  onOpen,
  onJumpIn,
  onFriendHover
}: {
  title: string
  host: string | null
  image: string | null
  attendees: number
  friends: ConnectedFriend[]
  disabled: boolean
  onOpen: () => void
  onJumpIn: (() => void) | null
  onFriendHover?: (friend: ConnectedFriend | null, e?: React.MouseEvent) => void
}): React.JSX.Element {
  return (
    <div className={styles.liveEvent}>
      <span className={styles.liveShadow} aria-hidden="true" />
      <div className={styles.liveBody}>
        <Thumb src={image} fallback={defaultPlace} className={styles.zoomThumb} />
        <span className={cx(styles.gradient, styles.liveGradient)} />
        <button type="button" className={styles.cover} aria-label={`Open ${title}`} onClick={onOpen} />
        <span className={cx(styles.badges, styles.liveBadges)}>
          <span className={styles.liveBadge}>
            <MaskIcon src={liveIcon} size={16} />
            LIVE
          </span>
          <OnlineBadge count={attendees} />
          <ConnectedFriends friends={friends} onHover={onFriendHover} />
        </span>
        <span className={styles.liveTitle}>{title}</span>
        {host && <span className={styles.liveHost}>By {host}</span>}
        {onJumpIn && <JumpInButton size="large" className={styles.liveJumpIn} disabled={disabled} onClick={onJumpIn} label={`Jump in to ${title}`} />}
      </div>
    </div>
  )
}

export function UpcomingEventCard({
  title,
  host,
  image,
  startsIn,
  interested,
  onOpen,
  onInterested,
  onCalendar,
  onShare
}: {
  title: string
  host: string | null
  image: string | null
  startsIn: string
  interested: boolean
  onOpen: () => void
  onInterested: () => void
  onCalendar: () => void
  onShare: (anchor: HTMLElement) => void
}): React.JSX.Element {
  return (
    <div className={cx(styles.upcoming, interested && styles.interested)}>
      <span className={styles.upcomingThumbFrame}>
        <Thumb src={image} fallback={defaultPlace} className={styles.zoomThumb} />
      </span>
      <button type="button" className={styles.cover} aria-label={`Open ${title}`} onClick={onOpen} />
      <span className={styles.upcomingInfo}>
        <span className={styles.upcomingTexts}>
          <span className={styles.upcomingTitle}>{title}</span>
          {host && (
            <span className={styles.upcomingHostRow}>
              <span className={styles.upcomingHostPrefix}>by</span>
              <span className={styles.upcomingHost}>{host}</span>
            </span>
          )}
        </span>
        <span className={styles.schedule}>
          <MaskIcon src={timeIcon} size={20} />
          <span className={styles.scheduleText}>{startsIn}</span>
        </span>
      </span>
      <span className={styles.actions}>
        <CardActionButton
          appearance="toggle"
          size="sm"
          iconSize={24}
          aria-label={interested ? 'Not interested' : 'Interested'}
          aria-pressed={interested}
          onClick={onInterested}
          icon={<img src={interested ? reminderOn : reminderOff} alt="" width={24} height={24} />}
        />
        <CardActionButton
          appearance="toggle"
          size="sm"
          iconSize={24}
          aria-label="Add to calendar"
          onClick={onCalendar}
          icon={<img src={addToCalendar} alt="" width={24} height={24} />}
        />
        <CardActionButton
          appearance="toggle"
          size="sm"
          iconSize={24}
          aria-label="Share"
          onClick={(e) => onShare(e.currentTarget)}
          icon={<img src={shareIcon} alt="" width={24} height={24} />}
        />
      </span>
    </div>
  )
}

export type FriendPresence = 'online' | 'away' | 'offline'

// The presence modifiers have their own names: the card shares this sheet with the online-count badge.
const PRESENCE_CLASS: Record<FriendPresence, string | undefined> = { online: styles.presenceOnline, away: styles.presenceAway, offline: undefined }

export function FriendCard({
  name,
  walletTag,
  verified,
  color,
  picture,
  presence,
  location,
  joinable,
  disabled = false,
  onOpen,
  onJoin
}: {
  name: string
  walletTag: string | null
  verified: boolean
  color: string
  picture: string | null
  presence: FriendPresence
  location: string
  joinable: boolean
  disabled?: boolean
  onOpen: () => void
  onJoin: () => void
}): React.JSX.Element {
  return (
    <div className={cx(styles.friend, joinable && styles.joinable, PRESENCE_CLASS[presence])}>
      <button type="button" className={styles.cover} aria-label={`${name}'s profile`} onClick={onOpen} />
      <LobbyPicture name={name} color={color} picture={picture} size={40} className={styles.friendPictureLarge} />
      <span className={styles.presence} />
      <span className={styles.friendName}>
        <span className={styles.friendNameText} style={{ color }}>
          {name}
        </span>
        {verified ? <img className={styles.verified} src={verifiedIcon} alt="Verified" width={12} height={12} /> : walletTag && <span className={styles.walletTag}>{walletTag}</span>}
      </span>
      <span className={styles.friendLocation}>
        <MaskIcon src={locationIcon} width={12} height={14} className={styles.locationIcon} />
        <span className={styles.friendLocationText}>{location}</span>
      </span>
      {joinable && (
        <button type="button" className={styles.join} aria-label={`Join ${name}`} disabled={disabled} onClick={onJoin}>
          <span className={styles.joinText}>JOIN</span>
          <MaskIcon src={jumpIn} size={16} />
        </button>
      )}
    </div>
  )
}

export function CommunityCard({
  title,
  image,
  isPrivate,
  members,
  narrow,
  onView
}: {
  title: string
  image: string | null
  isPrivate: boolean
  members: string
  narrow?: boolean
  onView: () => void
}): React.JSX.Element {
  return (
    <div className={cx(styles.community, narrow && styles.narrow)}>
      <Thumb src={image} fallback={defaultCommunity} className={styles.zoomThumb} />
      <span className={cx(styles.gradient, styles.communityGradient)} />
      <span className={styles.communityFooter}>
        <span className={styles.communityTitle}>{title}</span>
        <span className={styles.membersRow}>
          <MaskIcon src={isPrivate ? privateIcon : publicIcon} size={10} className={styles.visibilityIcon} />
          <span className={styles.membersText}>{isPrivate ? 'Private' : 'Public'}</span>
          <span className={styles.separator} />
          <span className={cx(styles.membersText, styles.members)}>{members}</span>
        </span>
      </span>
      <button type="button" className={styles.cover} aria-label={title} onClick={onView} />
      <button type="button" className={styles.view} aria-label={`View ${title}`} onClick={onView}>
        VIEW
      </button>
    </div>
  )
}

export function GalleryCard({ image, label, narrow, onOpen }: { image: string; label: string; narrow?: boolean; onOpen: () => void }): React.JSX.Element {
  return (
    <div className={cx(styles.photo, narrow && styles.narrow)}>
      <span className={cx(styles.outline, styles.photoOutline)} aria-hidden="true" />
      <div className={styles.photoBody}>
        <Thumb src={image} fallback={defaultPlace} className={styles.zoomThumb} />
        <button type="button" className={styles.cover} aria-label={label} onClick={onOpen} />
      </div>
    </div>
  )
}
