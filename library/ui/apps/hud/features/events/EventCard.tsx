// The cards an event shows as: small and big in a calendar column, big in a day's grid, the
// banner in the highlighted carousel, and the empty slot that offers to create one.

import { Button, CardActionButton, MaskIcon, Skeleton, Tooltip } from '@dcl/one-ui'
import { useState, type CSSProperties } from 'react'
import { Avatar, ContextMenu, openPopup } from '../../design'
import type { EventData, Friend } from '@explorer-core/engine/protocol'
import type { EventCommunity } from '../session/useEngineSession'
import addGradientIcon from '../../assets/events/add-icn-gradient.png'
import calendarAddIcon from '../../assets/events/add-to-calendar-icn.png'
import calendarIcon from '../../assets/events/calendar-icn.png'
import defaultImage from '../../assets/events/default-image-place.webp'
import jumpInIcon from '../../assets/events/jump-in-outline.png'
import linkIcon from '../../assets/events/link-icn.png'
import liveEventIcon from '../../assets/events/live-event.png'
import liveIcon from '../../assets/events/live-icn.png'
import playersIcon from '../../assets/events/players-icn.png'
import reminderOffIcon from '../../assets/events/reminder-off.png'
import reminderOnIcon from '../../assets/events/reminder-on.png'
import shareIcon from '../../assets/events/share-icn.png'
import timeIcon from '../../assets/events/time-icn.png'
import xIcon from '../../assets/events/x-icn.png'
import { eventDayText, eventTimeText, type EventLinkSource } from './eventFormat'
import type { EventActions } from './useEventActions'
import styles from './EventCard.module.css'

const FRIEND_FACES = 3

export function friendsAtEvent(event: Pick<EventData, 'connected_addresses'>, friends: Friend[]): Friend[] {
  if (event.connected_addresses.length === 0 || friends.length === 0) return []
  const here = new Set(event.connected_addresses.map((a) => a.toLowerCase()))
  return friends.filter((f) => here.has(f.address.toLowerCase()))
}

export interface EventCardProps {
  event: EventData
  friends: Friend[]
  community?: EventCommunity
  actions: EventActions
  onOpen: () => void
}


/** The event's picture over a loading sweep; the place art when it has none or it fails. */
export function EventImage({ src, className = '' }: { src: string | null; className?: string }): React.JSX.Element {
  const [state, setState] = useState<'loading' | 'loaded' | 'failed'>('loading')
  const [shown, setShown] = useState(src)
  if (shown !== src) {
    setShown(src)
    setState('loading')
  }
  const failed = src == null || src === '' || state === 'failed'
  return (
    <span className={`${styles.image} ${className}`.trim()}>
      {!failed && state === 'loading' && <Skeleton tone="band" className={styles.imageLoading} />}
      <img
        className={`${styles.imageArt} ${state === 'loaded' || failed ? styles.imageShown : ''}`.trim()}
        src={failed ? defaultImage : src}
        alt=""
        draggable={false}
        onLoad={() => setState((s) => (s === 'failed' ? s : 'loaded'))}
        onError={() => setState('failed')}
      />
    </span>
  )
}

function OnlineCounter({ event }: { event: EventData }): React.JSX.Element | null {
  const online = event.connected_addresses.length
  if (!event.live || online === 0) return null
  return (
    <span className={styles.online} aria-label={`${online} here now`}>
      <span className={styles.onlineDot} />
      <MaskIcon src={playersIcon} size={16} />
      {online}
    </span>
  )
}

/** Friends' faces, overlapped: the first three, then how many more. `tip` is the side a face's name shows on. */
export function FriendFaces({ friends, tip = 'top' }: { friends: Friend[]; tip?: 'top' | 'bottom' }): React.JSX.Element {
  return (
    <span className={styles.friends}>
      {friends.slice(0, FRIEND_FACES).map((f) => (
        <Tooltip appearance="hud" key={f.address} label={f.name} side={tip} className={styles.friend}>
          <Avatar src={f.picture} name={f.name} size={26} />
        </Tooltip>
      ))}
      {friends.length > FRIEND_FACES && <span className={styles.friendsMore}>+{friends.length - FRIEND_FACES}</span>}
    </span>
  )
}

function FriendsHere({ event, friends }: { event: EventData; friends: Friend[] }): React.JSX.Element | null {
  return event.live && friends.length > 0 ? <FriendFaces friends={friends} /> : null
}

function SocialInfo({ event, friends }: { event: EventData; friends: Friend[] }): React.JSX.Element {
  return (
    <span className={styles.social}>
      {event.live && (
        <span className={styles.liveBadge}>
          <MaskIcon src={liveIcon} size={18} />
          LIVE
        </span>
      )}
      <OnlineCounter event={event} />
      <FriendsHere event={event} friends={friends} />
    </span>
  )
}

function TimePill({ event }: { event: EventData }): React.JSX.Element {
  return (
    <span className={styles.time}>
      <MaskIcon src={timeIcon} size={20} />
      {eventTimeText(event, true)}
    </span>
  )
}

/** The Share button's menu, beside `anchor`. The card (an `article`) it is in keeps its hovered look while the menu is open. */
export function openShareMenu(anchor: HTMLElement, event: EventLinkSource, actions: Pick<EventActions, 'shareOnX' | 'copyLink'>): void {
  const rect = anchor.getBoundingClientRect()
  // the menu's layer takes the pointer from the card: the card keeps its hovered look meanwhile
  const card = anchor.closest('article')
  card?.setAttribute('data-menu-open', '')
  openPopup(
    (dismiss) => (
      <div className={styles.shareMenu} style={{ '--menu-left': `${rect.right}px`, '--menu-top': `${rect.top}px` } as CSSProperties} onClick={(e) => e.stopPropagation()}>
        <ContextMenu
          items={[
            {
              label: 'Share on X',
              icon: <MaskIcon src={xIcon} size={18} />,
              onClick: () => {
                dismiss()
                actions.shareOnX(event)
              }
            },
            {
              label: 'Copy link',
              icon: <MaskIcon src={linkIcon} size={18} />,
              onClick: () => {
                dismiss()
                actions.copyLink(event)
              }
            }
          ]}
        />
      </div>
    ),
    { dim: false, onClose: () => card?.removeAttribute('data-menu-open') }
  )
}

type ActionsSize = 'small' | 'large'

export function EventActionButtons({
  event,
  actions,
  size,
  remindLabel = false,
  variant = 'card',
  className = ''
}: {
  event: EventData
  actions: EventActions
  size: ActionsSize
  remindLabel?: boolean
  /** `detail` sits over the detail's picture: its own fill, and a reminder of a set width. `row` has no calendar
   *  button. */
  variant?: 'card' | 'detail' | 'row'
  className?: string
}): React.JSX.Element {
  const radius = size === 'small' ? 'button' : 'md'
  const icon = 24
  const actionSize = size === 'small' ? 'sm' : 'lg'
  // The event card's design nests a 24px glyph in its 32px small actions too.
  const actionIconSize = 24
  const tone = variant === 'detail' ? 'veil' : 'faint'
  const remind = variant === 'detail' ? styles.remindDetail : variant === 'row' ? styles.remindRow : styles.remindWide
  const jumpInClass = variant === 'detail' ? styles.jumpInDetail : variant === 'row' ? styles.jumpInRow : styles.jumpIn
  return (
    <span className={`${styles.actions} ${size === 'small' ? styles.actionsSmall : styles.actionsLarge} ${className}`.trim()}>
      {!event.live && !remindLabel && (
        <CardActionButton
          appearance="toggle"
          size={actionSize} iconSize={actionIconSize}
          aria-label="Remind me"
          aria-pressed={event.attending}
          aria-busy={actions.reminding(event)}
          disabled={actions.reminding(event)}
          onClick={() => actions.remind(event)}
          icon={<MaskIcon src={reminderOffIcon} size={actionIconSize} />}
          pressedIcon={<MaskIcon src={reminderOnIcon} size={actionIconSize} />}
        />
      )}
      {!event.live && remindLabel && (
        <Button appearance="hud" size="bare"
          radius={radius}
          variant={tone}
          className={`${remind} ${styles.remind}`}
          aria-label="Remind me"
          aria-pressed={event.attending}
          aria-busy={actions.reminding(event)}
          disabled={actions.reminding(event)}
          onClick={() => actions.remind(event)}
        >
          <MaskIcon src={event.attending ? reminderOnIcon : reminderOffIcon} size={icon} />
          <span>REMIND ME</span>
        </Button>
      )}
      {!event.live && variant !== 'row' && (
        <CardActionButton appearance="toggle" size={actionSize} iconSize={actionIconSize} aria-label="Add to calendar" onClick={() => actions.addToCalendar(event)} icon={<MaskIcon src={calendarAddIcon} size={actionIconSize} />} />
      )}
      {event.live && (
        <Button appearance="hud" size="bare" radius={radius} variant="primary" className={jumpInClass} onClick={() => actions.jumpIn(event)}>
          <span>JUMP IN</span>
          <MaskIcon src={jumpInIcon} size={24} />
        </Button>
      )}
      <CardActionButton appearance="toggle" size={actionSize} iconSize={actionIconSize} aria-label="Share" aria-haspopup="menu" onClick={(e) => openShareMenu(e.currentTarget, event, actions)} icon={<MaskIcon src={shareIcon} size={actionIconSize} />} />
    </span>
  )
}

function CommunityThumb({ src }: { src: string }): React.JSX.Element {
  const [failed, setFailed] = useState(false)
  return <span className={styles.communityThumb}>{src !== '' && !failed && <img src={src} alt="" draggable={false} onError={() => setFailed(true)} />}</span>
}

const cardState = (event: EventData): string => (event.live ? styles.live : event.attending ? styles.reminded : '')

/** The press that opens an event's detail, over its whole card or row; it draws no fill of its own. */
export function OpenButton({ event, onOpen, className = '' }: { event: EventData; onOpen: () => void; className?: string }): React.JSX.Element {
  return <button type="button" className={`${styles.open} ${className}`.trim()} aria-label={`Event: ${event.name}`} onClick={onOpen} />
}


// A small card's title is sized to its width: 20px while it fits, down to 16px
// before it is cut. Without measuring: by its length.
function fitName(name: string): number {
  return name.length <= 16 ? 20 : name.length === 17 ? 18 : 16
}

export function EventCardSmall({ event, actions, onOpen }: EventCardProps): React.JSX.Element {
  return (
    <article className={`${styles.card} ${styles.small} ${cardState(event)}`.trim()} aria-label={event.name}>
      <span className={styles.surface}>
        <span className={styles.glow} />
        <EventImage src={event.image} className={styles.smallImage} />
        {event.live && <span className={styles.liveStripe} />}
      </span>
      <OpenButton event={event} onOpen={onOpen} />
      {event.live && (
        <span className={styles.smallMarks}>
          <span className={styles.liveMark}>
            <MaskIcon src={liveEventIcon} size={18} />
          </span>
          <OnlineCounter event={event} />
        </span>
      )}
      <span className={styles.smallTitle}>
        <span className={styles.name} style={{ fontSize: fitName(event.name) }}>{event.name}</span>
        <span className={styles.host}>
          By <b>{event.user_name}</b>
        </span>
      </span>
      <span className={styles.smallTime}>
        <TimePill event={event} />
      </span>
      <EventActionButtons event={event} actions={actions} size="small" className={styles.smallActions} />
    </article>
  )
}

export function EventCardBig({ event, friends, community, actions, onOpen, wide = false }: EventCardProps & { wide?: boolean }): React.JSX.Element {
  return (
    <article className={`${styles.card} ${styles.big} ${wide ? styles.wide : ''} ${cardState(event)}`.trim()} aria-label={event.name}>
      <span className={styles.surface}>
        <span className={styles.glow} />
        <span className={styles.watermark} />
        <EventImage src={event.image} className={styles.bigImage} />
        {event.live && <span className={styles.liveStripe} />}
      </span>
      <OpenButton event={event} onOpen={onOpen} />
      <span className={styles.bigSocial}>
        <SocialInfo event={event} friends={friends} />
      </span>
      {community != null && (
        <Tooltip appearance="hud" label={community.name} side="top" className={styles.community}>
          <CommunityThumb src={community.thumbnail} />
        </Tooltip>
      )}
      <span className={styles.bigFooter}>
        <span className={styles.name}>{event.name}</span>
        <span className={styles.host}>
          By <b>{event.user_name}</b>
        </span>
        <span className={styles.bigTime}>
          <TimePill event={event} />
        </span>
        <EventActionButtons event={event} actions={actions} size="large" remindLabel className={styles.bigActions} />
      </span>
    </article>
  )
}

export function EventCardBanner({ event, friends, actions, onOpen, withDots }: EventCardProps & { withDots: boolean }): React.JSX.Element {
  return (
    <article className={`${styles.banner} ${withDots ? styles.bannerDots : ''}`.trim()} aria-label={event.name}>
      <span className={styles.bannerSurface}>
        <EventImage src={event.image_vertical ?? event.image} className={styles.bannerImage} />
        <span className={styles.bannerShade} />
        {event.live && <span className={styles.liveStripe} />}
      </span>
      <OpenButton event={event} onOpen={onOpen} />
      <span className={styles.bannerContent}>
        <SocialInfo event={event} friends={friends} />
        {!event.live && (
          <span className={styles.bannerDate}>
            <MaskIcon src={calendarIcon} size={18} />
            {eventDayText(event)}
            <MaskIcon src={timeIcon} size={18} />
            {eventTimeText(event, true)}
          </span>
        )}
        <span className={styles.bannerName}>{event.name}</span>
        <span className={styles.bannerHost}>
          Organized by <b>{event.user_name}</b>
        </span>
        <EventActionButtons event={event} actions={actions} size="large" remindLabel className={styles.bannerActions} />
      </span>
    </article>
  )
}

export function EventCardEmptySlot({ onClick }: { onClick: () => void }): React.JSX.Element {
  return (
    <button type="button" className={styles.emptySlot} aria-label="Create event on this day" onClick={onClick}>
      <span className={styles.emptySlotOutline} />
      <img src={addGradientIcon} alt="" width={50} height={50} draggable={false} />
      <span>CREATE EVENT</span>
    </button>
  )
}

export function EventCardSkeleton({ wide = false }: { wide?: boolean }): React.JSX.Element {
  return (
    <span className={`${styles.skeletonCard} ${wide ? styles.wide : ''}`.trim()} aria-hidden="true">
      <Skeleton tone="band" className={styles.skeletonImage} />
      <Skeleton tone="band" className={styles.skeletonTitle} />
      <Skeleton tone="band" className={styles.skeletonText} />
    </span>
  )
}
