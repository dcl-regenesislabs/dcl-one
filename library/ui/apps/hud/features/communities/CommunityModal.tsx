// Community detail modal: a wide card with a header
// (thumbnail, name, public/private, members, description, open-chat, Join/Joined, ⋮),
// ANNOUNCEMENTS / MEMBERS / PLACES / PHOTOS tabs, and an Upcoming Events sidebar. Data
// (places) arrives via the bridge `communityDetail` relay; the announcements (Announcements.tsx),
// the members, the Members tab's sections, the photos and the events are read a page at a time.

import { useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react'
import { Avatar, KebabMenu, Plus, Tabs, VerifiedBadge, openPopup, showConfirm, showToast, type ContextMenuItem, type TabItem } from '../../design'
import joinStreamIcon from '../../assets/voice/join-stream.png'
import streamIcon from '../../assets/voice/stream-small.png'
import endStreamIcon from '../../assets/voice/end-stream.png'
import listeningIcon from '../../assets/voice/stream-listening.png'
import chatIcon from '../../assets/communities/chat-icn.png'
import menuIcon from '../../assets/communities/menu-vertical-icn.png'
import leaveIcon from '../../assets/communities/leave-icon.png'
import notificationIcon from '../../assets/communities/notification-icn.png'
import deleteIcon from '../../assets/communities/delete-icn.png'
import linkIcon from '../../assets/events/link-icn.png'
import editIcon from '../../assets/lobby/edit-icn.png'
import checkIcon from '../../assets/lobby/checkmark-icn-thin.png'
import publicIcon from '../../assets/lobby/public-icn.png'
import privateIcon from '../../assets/lobby/private-icn.png'
import defaultThumbnail from '../../assets/lobby/thumbnail-default.png'
import invitesRequestImage from '../../assets/communities/invites-request-img.png'
import bannedImage from '../../assets/communities/banned-img.png'
import placesEmptyImage from '../../assets/communities/places-empty-img.png'
import privateImage from '../../assets/communities/private-community-img.png'
import photosEmptyImage from '../../assets/communities/photos-empty-img.png'
import addPlaceIcon from '../../assets/events/add-icn-gradient.png'
import eventsEmptyImage from '../../assets/events/empty-events-img.png'
import playersIcon from '../../assets/events/players-icn.png'
import { splitName } from '@explorer-core/lib/identity'
import { relationshipOf, type Relationship } from '@explorer-core/lib/relationship'
import { knownUserColor } from '../session/profileStore'
import { isMemberRole, memberActions, roleLabel } from '@explorer-core/features/communities/roles'
import { useOptionalSession, useSession } from '../session/SessionContext'
import { openPlaceDetail } from '../places/PlaceDetail'
import { travelToPlace } from '../places/PlaceActions'
import { PlaceCard as BrowsePlaceCard } from '../places/PlaceCard'
import { usePhotoViewer } from '../gallery/usePhotoViewer'
import { travelToPhoto } from '../gallery/reelActions'
import { openCommunityEditModal } from './CommunityCreateModal'
import { RequestRowActions } from './RequestRowActions'
import { openPassport } from '../profile/Passport'
import { openMemberMenu, type CardAction } from './MemberMenu'
import { USER_MENU_ICON } from '../profileCard/userMenu'
import { confirmUnblock } from '../friends/friendDialogs'
import { openFriendRequest } from '../friends/FriendRequestPopup'
import type {
  Community,
  CommunityDetailMessage,
  CommunityMember,
  CommunityMemberAction,
  CommunityMemberSection,
  CommunityRequestMember,
  CommunityPlace,
  DiscoverPlace,
  EventData,
  GalleryPhoto
} from '@explorer-core/engine/protocol'
import type { CommunityEvents, CommunityMemberSectionRead, CommunityMembers, CommunityPhotos, CommunityPosts } from '../session/useEngineSession'
import { Announcements } from './Announcements'
import { LoadMore } from './LoadMore'
import { EventActionButtons, EventImage, OpenButton } from '../events/EventCard'
import { openEventDetail } from '../events/EventDetail'
import { eventTimeText } from '../events/eventFormat'
import { useEventActions } from '../events/useEventActions'
import { inCommunityStream, startCallWith, streamAct, streamGate, streamLive, streamPending } from '../voiceChat/callGate'
import styles from './CommunityModal.module.css'
import { getHudScale } from '@explorer-core/lib/hudScale'
import { siteUrl } from '@hud-host'
import { utmSource } from '@explorer-core/lib/utm'
import { Button, EmptyState, MaskIcon, MenusAdd, MenusBanMember, MenusBlock, MenusGrantOp, MenusPending, MenusRemoveMember, MenusRevokeOp, MenusTransferCommunity, MenusUnfriend, PlaceCard as SharedPlaceCard, ScrollThumb, Skeleton, Spinner } from '@dcl/one-ui'

type Tab = 'announcements' | 'members' | 'places' | 'photos'
const TABS: TabItem<Tab>[] = [
  { id: 'announcements', label: 'ANNOUNCEMENTS' },
  { id: 'members', label: 'MEMBERS' },
  { id: 'places', label: 'PLACES' },
  { id: 'photos', label: 'PHOTOS' }
]
function compact(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`
  if (n >= 1000) return `${(n / 1000).toFixed(n >= 10_000 ? 0 : 1)}k`
  return String(n)
}

function Loading({ count, className, list = styles.loadingList }: { count: number; className: string; list?: string }): React.JSX.Element {
  return (
    <div className={list} role="status" aria-label="Loading" aria-busy="true">
      {Array.from({ length: count }, (_, i) => (
        <Skeleton key={i} tone="overlay" className={className} />
      ))}
    </div>
  )
}

/** The description at its full size when it fits its box, and smaller, down to `DESC_MIN` px, when
 *  it does not; what still does not fit is cut at the box, and the whole text is the tooltip. */
const DESC_MAX = 16
const DESC_MIN = 12
function Description({ text }: { text: string }): React.JSX.Element {
  const ref = useRef<HTMLParagraphElement>(null)
  useLayoutEffect(() => {
    const el = ref.current
    if (el == null) return
    let size = DESC_MAX
    el.style.fontSize = `${size}px`
    while (size > DESC_MIN && el.scrollHeight > el.clientHeight) {
      size -= 1
      el.style.fontSize = `${size}px`
    }
  }, [text])
  return <p ref={ref} className={styles.desc} title={text}>{text}</p>
}

/** The row's friendship buttons: Add Friend, Accept Friend, Request
 *  Sent (Cancel Request on hover) and Blocked (Unblock on hover). Friends get none. */
export type FriendAction = 'add' | 'accept' | 'cancel' | 'unblock'

function FriendButton({ relationship, onAction }: { relationship: Relationship; onAction: (action: FriendAction) => void }): React.JSX.Element | null {
  const plate = (className: string, label: string, onClick: () => void, children: React.ReactNode): React.JSX.Element => (
    <Button appearance="hud" size="bare" variant="clear" className={`${styles.friendBtn} ${className}`} aria-label={label} onClick={onClick}>
      {children}
    </Button>
  )
  if (relationship === 'none') return plate(styles.friendAdd, 'ADD FRIEND', () => onAction('add'), <><MenusAdd size={20} aria-hidden="true" /> ADD FRIEND</>)
  if (relationship === 'incoming') return plate(styles.friendAdd, 'ACCEPT FRIEND', () => onAction('accept'), <><MenusAdd size={20} aria-hidden="true" /> ACCEPT FRIEND</>)
  if (relationship === 'requested') {
    return plate(
      styles.friendSent,
      'Request Sent, Cancel Request',
      () => onAction('cancel'),
      <>
        <span className={styles.friendIdle}><MenusPending size={18} /> REQUEST SENT</span>
        <span className={`${styles.friendHover} ${styles.friendSmall}`}><MenusUnfriend size={18} /> CANCEL REQUEST</span>
      </>
    )
  }
  if (relationship === 'blocked') {
    return plate(
      styles.friendBlocked,
      'Blocked, Unblock',
      () => onAction('unblock'),
      <>
        <span className={styles.friendIdle}><MenusBlock size={20} /> BLOCKED</span>
        <span className={styles.friendHover}>UNBLOCK</span>
      </>
    )
  }
  return null
}

export function MemberRow({
  member,
  self,
  relationship = 'none',
  busy,
  menuOpen,
  actions,
  onView,
  onFriend = () => undefined,
  onMenu
}: {
  member: CommunityMember
  /** The signed-in user's own row, or the user is not known yet: no friendship button and no menu. */
  self: boolean
  relationship?: Relationship
  /** An action on this member is running. */
  busy: boolean
  menuOpen: boolean
  /** The row's own buttons (a request's ACCEPT and REJECT, an invite's CANCEL, a ban's UNBAN),
   *  shown instead of the friendship button. */
  actions?: React.ReactNode
  onView: () => void
  onFriend?: (action: FriendAction) => void
  onMenu: (anchor: HTMLElement) => void
}): React.JSX.Element {
  const label = roleLabel(member.role)
  const color = knownUserColor(member.address, member.name)
  const { base, tag } = splitName(member.name)
  return (
    <div className={`${styles.member} ${menuOpen ? styles.memberActive : ''}`.trim()}>
      <button type="button" className={styles.memberMain} aria-label={`View ${base}'s profile`} onClick={onView}>
        <Avatar src={member.picture} name={base} color={color} size={60} framed className={styles.memberAvatar} />
        <span className={styles.memberInfo}>
          <span className={styles.memberName} style={{ color }}>
            {base}
            {member.hasClaimedName === true ? <VerifiedBadge size={14} /> : <span className={styles.memberTag}>{tag !== '' ? tag : `#${member.address.slice(-4)}`}</span>}
          </span>
          {label && <span className={styles.memberRole}>{label}</span>}
        </span>
      </button>
      {actions != null ? <span className={styles.rowActions}>{actions}</span> : !self && <FriendButton relationship={relationship} onAction={onFriend} />}
      {/* its place is kept while hidden, so the row's buttons stay put as the pointer comes and goes */}
      <Button
        appearance="hud"
        size="bare"
        variant="clear"
        className={styles.memberMenu}
        aria-label={`More options for ${base}`}
        aria-haspopup="menu"
        aria-expanded={menuOpen}
        disabled={busy || self}
        hidden={self ? true : undefined}
        onClick={(e) => onMenu(e.currentTarget)}
      >
        <MaskIcon src={menuIcon} width={5.5} height={20} />
      </Button>
    </div>
  )
}

function MemberTabs({ tabs, value, requests, onChange }: { tabs: MemberTab[]; value: MemberTab; requests: number; onChange: (tab: MemberTab) => void }): React.JSX.Element {
  const items: TabItem<MemberTab>[] = tabs.map((t) => ({ id: t, label: SECTION_LABEL[t], ...(t === 'requests' && requests > 0 ? { badge: requests } : {}) }))
  return <Tabs variant="pill" className={styles.memberTabs} items={items} value={value} onChange={onChange} aria-label="Member sections" />
}

/** Placeholder rows while the members load. */
function MemberSkeleton(): React.JSX.Element {
  return (
    <div className={styles.memberGrid} role="status" aria-label="Loading" aria-busy="true">
      {Array.from({ length: 12 }, (_, i) => (
        <div key={i} className={styles.memberSkeleton}>
          <Skeleton tone="band" className={styles.skeletonFace} />
          <span className={styles.skeletonLines}>
            <Skeleton tone="band" className={styles.skeletonName} />
            <Skeleton tone="band" className={styles.skeletonLine} />
          </span>
        </div>
      ))}
    </div>
  )
}

/** The end of a paged list of member rows: reads the next page when it comes into view, and shows
 *  that one is on its way. */
function MoreRows({ count, total, loadingMore, onLoadMore }: { count: number; total: number; loadingMore: boolean; onLoadMore: () => void }): React.JSX.Element {
  return (
    <>
      {count < total && <LoadMore count={count} onVisible={onLoadMore} />}
      {loadingMore && (
        <div className={styles.loadingMore}>
          <Spinner variant="thin" size={20} />
        </div>
      )}
    </>
  )
}

/** Without the places service's row, or a session, the card has no actions. A jump closes the
 *  community card (`onTravelled`). */
function PlaceCard({ place, onDelete, deleting = false, onTravelled }: { place: CommunityPlace; onDelete?: () => void; deleting?: boolean; onTravelled: () => void }): React.JSX.Element {
  const session = useOptionalSession()
  return (
    <div className={styles.placeTile}>
      {session != null && place.detail != null ? (
        <LinkedPlaceCard detail={place.detail} likeRate={place.likeRate} onTravelled={onTravelled} />
      ) : (
        <SharedPlaceCard
          product="explorer"
          title={place.title}
          image={place.thumbnail}
          lazyCover
          coords={place.positions}
          rating={place.likeRate != null ? Math.round(place.likeRate * 100) : undefined}
        />
      )}
      {onDelete != null && (
        <Button appearance="hud" size="bare" variant="clear" className={styles.placeDelete} aria-label={`Delete ${place.title}`} disabled={deleting} onClick={onDelete}>
          <MaskIcon src={deleteIcon} size={24} />
        </Button>
      )}
    </div>
  )
}

/** `likeRate`: the community row's, for a catalogue row that has none. */
function LinkedPlaceCard({ detail: row, likeRate, onTravelled }: { detail: DiscoverPlace; likeRate?: number; onTravelled: () => void }): React.JSX.Element {
  const detail = useMemo(() => (row.like_rate == null && likeRate != null ? { ...row, like_rate: likeRate } : row), [row, likeRate])
  const session = useSession()
  // as the Places, Map and Gallery pages: a jump that goes ahead closes the Communities page too
  const travel = (to: DiscoverPlace): boolean => {
    const outcome = travelToPlace(to, session.map)
    if (outcome === 'refused') return false
    if (outcome === 'sent' && session.communities.open) session.communities.toggle()
    onTravelled()
    return true
  }
  // the row came from a signed read, so it already carries the user's votes and favourite
  return <BrowsePlaceCard place={detail} signedRow keepDetails onClick={() => openPlaceDetail({ place: detail, onJumpIn: travel })} onTravel={travel} />
}

/** The first tile in the card's Places grid for owners and moderators: opens the
 *  Edit Community form, where places are linked. */
function AddPlaceTile({ onClick }: { onClick: () => void }): React.JSX.Element {
  return (
    <Button appearance="hud" size="bare" variant="clear" className={styles.addPlace} onClick={onClick}>
      <img src={addPlaceIcon} alt="" className={styles.addPlaceIcon} />
      ADD PLACE
    </Button>
  )
}

function PhotoTile({ photo, label, onOpen }: { photo: GalleryPhoto; label: string; onOpen: () => void }): React.JSX.Element {
  return (
    <Button appearance="hud" size="bare" variant="clear" className={styles.photo} aria-label={label} onClick={onOpen}>
      <img src={photo.thumbnailUrl ?? photo.url} alt="" loading="lazy" />
    </Button>
  )
}

export const NO_PLACES = 'No Places linked to this Community yet.'
export const NO_PHOTOS = 'No photos here yet!'

function Photos({ photos, manager, onOpen, onLoadMore, onRetry, onEdit }: { photos: CommunityPhotos | null; manager: boolean; onOpen: (index: number) => void; onLoadMore: () => void; onRetry: () => void; onEdit?: () => void }): React.JSX.Element {
  if (photos == null || photos.loading) return <Loading count={12} className={styles.loadingPhoto} list={styles.photoGrid} />
  if (photos.failed) {
    return <EmptyState variant="inline" tone="error" title={SECTION_LOAD_ERROR} actions={[{ label: 'RETRY', variant: 'outline', onClick: onRetry }]} />
  }
  if (photos.photos.length === 0) {
    return (
      <div className={styles.sectionEmpty}>
        <EmptyState
          className={styles.photosEmpty}
          icon={<img src={photosEmptyImage} alt="" className={styles.sectionEmptyImage} />}
          title={NO_PHOTOS}
          subtitle={
            manager ? (
              <>
                Public photos taken at LANDs or Worlds linked to your Community will appear here. Open the{' '}
                {onEdit != null ? <Button variant="inline" onClick={onEdit}>Community Editor</Button> : 'Community Editor'} to link your Places to this Community.
              </>
            ) : undefined
          }
        />
      </div>
    )
  }
  return (
    <>
      <div className={styles.photoGrid}>
        {photos.photos.map((ph, i) => <PhotoTile key={ph.id} photo={ph} label={`Open photo ${i + 1}`} onOpen={() => onOpen(i)} />)}
      </div>
      {photos.moreFailed ? (
        <EmptyState variant="inline" tone="error" title={SECTION_LOAD_ERROR} actions={[{ label: 'RETRY', variant: 'outline', onClick: onLoadMore }]} />
      ) : (
        !photos.done && <LoadMore count={photos.photos.length} onVisible={onLoadMore} />
      )}
      {photos.loadingMore && (
        <div className={styles.loadingMore}>
          <Spinner variant="thin" size={20} />
        </div>
      )}
    </>
  )
}

export const NO_EVENTS = 'No Upcoming Events'
export const LINK_EVENT_HINT = "Link an event to your Community on the 'Submit Event' form."

function EventRow({ event, onTravelled }: { event: EventData; onTravelled: () => void }): React.JSX.Element {
  const session = useOptionalSession()
  if (session == null) return <EventRowFace event={event} />
  return <ActionableEventRow event={event} onTravelled={onTravelled} />
}

function EventRowFace({ event, actions, onOpen }: { event: EventData; actions?: React.ReactNode; onOpen?: () => void }): React.JSX.Element {
  return (
    <article className={`${styles.event} ${actions != null ? styles.eventActionable : ''}`.trim()} aria-label={event.name}>
      {onOpen != null && <OpenButton event={event} onOpen={onOpen} className={styles.eventOpen} />}
      <div className={styles.eventThumb}>
        <EventImage src={event.image} className={styles.eventImage} />
        {event.live && <LiveMark online={event.connected_addresses.length} />}
      </div>
      <div className={styles.eventInfo}>
        <span className={styles.eventDate}>{eventTimeText(event, false)}</span>
        <span className={styles.eventName} title={event.name}>{event.name}</span>
        {actions}
      </div>
    </article>
  )
}

function LiveMark({ online }: { online: number }): React.JSX.Element {
  return (
    <span className={styles.eventLive}>
      <span>LIVE</span>
      {online > 0 && (
        <span className={styles.eventLiveCount} aria-label={`${online} here now`}>
          <MaskIcon src={playersIcon} size={14} />
          {online}
        </span>
      )}
    </span>
  )
}

function ActionableEventRow({ event, onTravelled }: { event: EventData; onTravelled: () => void }): React.JSX.Element {
  const session = useSession()
  const actions = useEventActions()
  const jumpIn = (to: EventData): boolean => {
    if (!actions.jumpIn(to)) return false
    if (session.communities.open) session.communities.toggle()
    onTravelled()
    return true
  }
  return (
    <EventRowFace
      event={event}
      onOpen={() => openEventDetail(event.id, jumpIn)}
      actions={<EventActionButtons event={event} actions={{ ...actions, jumpIn }} size="small" remindLabel variant="row" className={styles.eventActions} />}
    />
  )
}

const MEMBER_ACTION_LABEL: Record<CommunityMemberAction, string> = {
  demote: 'Demote Moderator',
  promote: 'Promote Moderator',
  transfer: 'Make Community Owner',
  kick: 'Remove Member',
  ban: 'Ban'
}
const MEMBER_ACTION_ICON: Record<CommunityMemberAction, React.ReactNode> = {
  demote: <MenusRevokeOp size={USER_MENU_ICON} />,
  promote: <MenusGrantOp size={USER_MENU_ICON} />,
  transfer: <MenusTransferCommunity size={USER_MENU_ICON} />,
  kick: <MenusRemoveMember size={USER_MENU_ICON} />,
  ban: <MenusBanMember size={USER_MENU_ICON} />
}
const TRANSFER_NEEDS_NAME = 'Community ownership can only be transferred to users who own a NAME.'

// The Members tab's sections for owners and moderators, Join Requests for private communities
// only, each with its empty text
type MemberTab = 'members' | CommunityMemberSection
const SECTION_LABEL: Record<MemberTab, string> = { members: 'MEMBERS', banned: 'BANNED', requests: 'JOIN REQUESTS', invites: 'INVITED' }
const SECTION_EMPTY: Record<CommunityMemberSection, { title: string; body?: string; image: string }> = {
  banned: { title: 'No Banned Accounts', body: "Banned accounts won't be able to find your Community.", image: bannedImage },
  requests: { title: 'No Requests', image: invitesRequestImage },
  invites: { title: 'No Invites', image: invitesRequestImage }
}
export const SECTION_LOAD_ERROR = 'There was an error loading this list. Please try again.'
// a private community's card, for someone who is not in it
export const PRIVATE_TITLE = 'This is a Private Community'
export const PRIVATE_TEXT = 'You must be a member of this Community to see its profile.'
export const PRIVATE_EVENTS_TEXT = "Only members can see this Community's events."

const ROW_LOOK = { accept: `${styles.rowBtn} ${styles.rowAccept}`, quiet: `${styles.rowBtn} ${styles.rowQuiet}` }

// one object, so a card without sections keeps the same props between renders
const NO_SECTIONS: Partial<Record<CommunityMemberSection, CommunityMemberSectionRead>> = {}

export const LINK_COPIED = 'Link successfully copied!'

// The viewer reads the next page of photos this many before the last one held.
const PHOTOS_AHEAD = 3

/** The community's page on the site, with the utm fields that tell this client's shared links
 *  apart. */
export function communityLink(id: string): string {
  return `${siteUrl(`/social/communities/${encodeURIComponent(id)}`)}?utm_org=dcl&utm_source=${utmSource()}&utm_medium=organic&utm_campaign=communities`
}

/** The question before leaving, from the card's Joined button and its menu. */
export function confirmLeave(community: Community): Promise<boolean> {
  return showConfirm({
    title: `Are you sure you want to leave '${community.name}'?`,
    body: community.thumbnail != null && community.thumbnail !== '' ? <img className={styles.confirmThumb} src={community.thumbnail} alt="" /> : undefined,
    confirmLabel: 'YES',
    cancelLabel: 'NO'
  })
}

/** The question before rejecting an invite, on the card and on a browse card. */
export function confirmRejectInvite(community: Community): Promise<boolean> {
  return showConfirm({
    title: `Are you sure you want to delete your invitation to the [${community.name}] Community?`,
    body: community.thumbnail != null && community.thumbnail !== '' ? <img className={styles.confirmThumb} src={community.thumbnail} alt="" /> : undefined,
    confirmLabel: 'YES',
    cancelLabel: 'NO'
  })
}

export function CommunityModal({
  community,
  detail,
  onReloadDetail,
  members = null,
  onLoadMembers,
  onLoadMoreMembers,
  error = null,
  failure = null,
  inWorld = true,
  notifications = null,
  onNotifications,
  me = null,
  relationship = () => undefined,
  onJoin,
  onRequestToJoin,
  onCancelRequest,
  onLeave,
  onFriend = () => undefined,
  onViewProfile = () => undefined,
  onMemberMenu = () => undefined,
  onMemberAction,
  onOpenChat,
  stream,
  onEdit,
  onDelete,
  onRemovePlace,
  onAcceptInvite,
  onRejectInvite,
  sections = NO_SECTIONS,
  onLoadSection,
  onLoadMoreSection,
  onManageRequest,
  onUnban,
  photos = null,
  onOpenPhoto = () => undefined,
  onLoadMorePhotos = () => undefined,
  onRetryPhotos = () => undefined,
  posts = null,
  onLoadMorePosts,
  events = null,
  onLoadEvents,
  onLoadMoreEvents,
  onCreateEvent,
  onPost,
  onDeletePost,
  onLikePost,
  onClose
}: {
  community: Community
  detail: CommunityDetailMessage | null
  /** Read the detail again, after its places could not be read. */
  onReloadDetail?: () => void
  /** The Members tab's members, read a page at a time; null until the first read starts. */
  members?: CommunityMembers | null
  /** Read the members again, after a first page that could not be read. */
  onLoadMembers?: () => void
  /** The end of the members read so far came into view. */
  onLoadMoreMembers?: () => void
  /** Why the community could not be read, said on the card. */
  error?: string | null
  /** The last action on this community that failed (it was toasted): a new one releases the
   *  buttons that waited on it. */
  failure?: unknown
  /** The user is in the world: the chat and the voice stream are there, so the card offers them
   *  only then. */
  inWorld?: boolean
  /** Whether the user receives this community's notifications (`subscribed` null until read), for
   *  the menu's toggle; the toggle is held while `busy`. */
  notifications?: { subscribed: boolean | null; busy: boolean } | null
  onNotifications?: (subscribed: boolean) => void
  onJoin: (id: string) => void
  onRequestToJoin: (id: string) => void
  onCancelRequest: (id: string, requestId: string) => void
  onLeave: (id: string) => void
  /** The signed-in user: their own row has no menu, and a transfer shows them handing over. */
  me?: { address: string; name: string; picture?: string } | null
  /** The signed-in user's friendship with a member, for the row's button; undefined while the
   *  friends list has no answer, and the member's own row says it then. */
  relationship?: (address: string) => Relationship | undefined
  /** A member row's friendship button. */
  onFriend?: (member: CommunityMember, action: FriendAction) => void
  /** A member row's click: their passport. */
  onViewProfile?: (address: string) => void
  /** Open a member's menu at its button, with the owner's or moderator's actions; `onClose` runs
   *  when it closes. */
  onMemberMenu?: (member: CommunityMember, anchor: HTMLElement, actions: CardAction[], onClose: () => void) => void
  /** Run an owner's or moderator's action on a member (asked first for a transfer, a kick or a ban). */
  onMemberAction?: (id: string, address: string, action: CommunityMemberAction) => void
  onOpenChat: () => void
  /** The community's voice stream: live, whether the local user is in it, and whether they may
   *  open one (owner or moderator). `onListening` is the press on the stream the user is in. */
  stream?: { live: boolean; inStream: boolean; canStart: boolean; pending: boolean; participants: number; onStart: () => void; onJoin: () => void; onListening: () => void; onLeave: () => void }
  /** Open the Edit Community form (owners and moderators). */
  onEdit?: () => void
  /** Delete the community (owner only; asked first). */
  onDelete?: (id: string) => void
  /** Unlink a place the user owns (owners and moderators; asked first). */
  onRemovePlace?: (id: string, placeId: string) => void
  /** Accept or reject the user's pending invite (a reject is asked first). */
  onAcceptInvite?: (id: string, inviteId: string) => void
  onRejectInvite?: (id: string, inviteId: string) => void
  /** The Members tab's other sections, for owners and moderators, as last read. */
  sections?: Partial<Record<CommunityMemberSection, CommunityMemberSectionRead>>
  /** Read one of those sections (on opening it, and Join Requests on opening a private card). */
  onLoadSection?: (section: CommunityMemberSection) => void
  /** The end of a section's rows read so far came into view. */
  onLoadMoreSection?: (section: CommunityMemberSection) => void
  /** Answer a member's join request, or cancel an invite sent to them. */
  onManageRequest?: (member: CommunityRequestMember, intention: 'accepted' | 'rejected' | 'cancelled') => void
  onUnban?: (member: CommunityRequestMember) => void
  /** Null until the card's places are read. */
  photos?: CommunityPhotos | null
  onOpenPhoto?: (index: number) => void
  onLoadMorePhotos?: () => void
  onRetryPhotos?: () => void
  /** The Announcements tab, read a page at a time, and what can be done there. */
  posts?: CommunityPosts | null
  onLoadMorePosts?: () => void
  /** The community's events, read a page at a time; null until the first page is asked for. */
  events?: CommunityEvents | null
  /** Read the events again, after a first page that could not be read. */
  onLoadEvents?: () => void
  onLoadMoreEvents?: () => void
  /** Open the site's form for a new event of this community (owners and moderators). */
  onCreateEvent?: () => void
  onPost?: (content: string) => void
  onDeletePost?: (postId: string) => void
  onLikePost?: (postId: string, like: boolean) => void
  onClose: () => void
}): React.JSX.Element {
  const [tab, setTab] = useState<Tab>('announcements')
  const scroller = useRef<HTMLDivElement>(null)
  const eventsScroller = useRef<HTMLDivElement>(null)
  const tabsRow = useRef<HTMLDivElement>(null)
  const placesSlot = useRef<HTMLSpanElement>(null)
  const [placesPlusAt, setPlacesPlusAt] = useState<{ left: number; top: number } | null>(null)
  const [coverFailed, setCoverFailed] = useState(false)
  // the places being deleted: their delete waits for the card's places (or an error) to come back
  const [removing, setRemoving] = useState<ReadonlySet<string>>(new Set())
  // the members acted on: their menu waits for the card's members (or an error) to come back
  const [acting, setActing] = useState<ReadonlySet<string>>(new Set())
  // released when the card's data comes back, or when an error arrives (not when one is cleared:
  // a new action clears the last error while it is still running)
  useEffect(() => {
    setRemoving(new Set())
    setActing(new Set())
  }, [detail, members, sections])
  useEffect(() => {
    if (error == null && failure == null) return
    setRemoving(new Set())
    setActing(new Set())
  }, [error, failure])
  const [menuFor, setMenuFor] = useState<string | null>(null)
  const member = isMemberRole(community.role)
  const isPrivate = community.privacy === 'private'
  // a pending invite replaces the join, chat and edit buttons
  const inviteId = !member ? community.pendingInviteId : undefined
  const [memberTab, setMemberTab] = useState<MemberTab>('members')
  const manager = community.role === 'owner' || community.role === 'moderator'
  const memberTabs: MemberTab[] = manager ? ['members', ...(isPrivate ? (['requests'] as const) : []), 'invites', 'banned'] : ['members']
  const shownTab: MemberTab = memberTabs.includes(memberTab) ? memberTab : 'members'
  const requestsCount = sections.requests?.total ?? 0
  // the Join Requests counter is read when a private card opens for its owner or moderator
  const wantsRequestsCount = manager && isPrivate
  useEffect(() => {
    if (wantsRequestsCount) onLoadSection?.('requests')
  }, [wantsRequestsCount, community.id]) // eslint-disable-line react-hooks/exhaustive-deps
  const openMemberTab = (tab: MemberTab): void => {
    setMemberTab(tab)
    if (tab !== 'members') onLoadSection?.(tab)
  }
  const runRowAction = (row: CommunityRequestMember, run: () => void): void => {
    setActing((prev) => new Set(prev).add(row.address))
    run()
  }
  const rowActions = (section: CommunityMemberSection, row: CommunityRequestMember): React.ReactNode => (
    <RequestRowActions
      look={ROW_LOOK}
      section={section}
      busy={acting.has(row.address)}
      onAnswer={(intention) => runRowAction(row, () => onManageRequest?.(row, intention))}
      onUnban={() => runRowAction(row, () => onUnban?.(row))}
    />
  )
  const showCover = community.thumbnail != null && community.thumbnail !== '' && !coverFailed
  const loading = detail == null

  // until the user's own profile is known, no row offers controls: any of them could be theirs
  const noControls = (address: string): boolean => me == null || me.address.toLowerCase() === address.toLowerCase()
  const runMemberAction = (member: CommunityMember, action: CommunityMemberAction): void => {
    setActing((prev) => new Set(prev).add(member.address))
    onMemberAction?.(community.id, member.address, action)
  }
  // a transfer, a kick or a ban is asked first; promoting and demoting run at once
  const askMemberAction = (member: CommunityMember, action: CommunityMemberAction): void => {
    const name = splitName(member.name).base
    const face = <Avatar src={member.picture} name={name} color={knownUserColor(member.address, member.name)} size={64} />
    const confirm =
      action === 'transfer'
        ? showConfirm({
            title: `Transferring Community Ownership to ${name}`,
            body: (
              <div className={styles.confirmTransfer}>
                <div className={styles.confirmFaces}>
                  {me != null && <Avatar src={me.picture} name={splitName(me.name).base} color={knownUserColor(me.address, me.name)} size={64} />}
                  <MenusTransferCommunity size={24} />
                  {face}
                </div>
                <p>Once you transfer ownership of a Community, you will be demoted from Owner to Moderator. This action cannot be undone by you.</p>
              </div>
            ),
            confirmLabel: 'TRANSFER',
            cancelLabel: 'CANCEL'
          })
        : action === 'kick'
          ? showConfirm({ title: `Are you sure you want to remove [${name}] from the [${community.name}] Community?`, body: face, confirmLabel: 'KICK', cancelLabel: 'CANCEL' })
          : action === 'ban'
            ? showConfirm({ title: `Are you sure you want to ban [${name}] from the [${community.name}] Community?`, body: face, confirmLabel: 'BAN', cancelLabel: 'CANCEL' })
            : Promise.resolve(true)
    void confirm.then((yes) => {
      if (yes) runMemberAction(member, action)
    })
  }
  const openMemberMenu = (member: CommunityMember, anchor: HTMLElement): void => {
    const actions: CardAction[] =
      onMemberAction == null
        ? []
        : memberActions(community.role, member).map(({ action, needsName }) => ({
            label: MEMBER_ACTION_LABEL[action],
            icon: MEMBER_ACTION_ICON[action],
            onClick: () => askMemberAction(member, action),
            ...(needsName === true ? { disabledReason: TRANSFER_NEEDS_NAME } : {})
          }))
    setMenuFor(member.address)
    onMemberMenu(member, anchor, actions, () => setMenuFor(null))
  }
  const confirmDelete = (): void => {
    void showConfirm({
      title: `Are you sure you want to delete [${community.name}] Community?`,
      body: showCover ? <img className={styles.confirmThumb} src={community.thumbnail} alt="" /> : undefined,
      confirmLabel: 'CONTINUE',
      cancelLabel: 'CANCEL'
    }).then((yes) => {
      if (yes) onDelete?.(community.id)
    })
  }
  // owners and moderators get the ADD PLACE tile, and delete on the places they own
  const canModify = community.role === 'owner' || community.role === 'moderator'
  // A tab is a button and cannot hold another: the PLACES tab keeps an empty slot after its label,
  // and the plus that opens the Edit Community form is a button of its own laid over it.
  const showPlacesPlus = canModify && onEdit != null
  const tabItems = useMemo(
    () => (showPlacesPlus ? TABS.map((t) => (t.id === 'places' ? { ...t, iconAfter: <span ref={placesSlot} className={styles.placesSlot} aria-hidden /> } : t)) : TABS),
    [showPlacesPlus]
  )
  useLayoutEffect(() => {
    const row = tabsRow.current
    const slot = placesSlot.current
    if (!showPlacesPlus || row == null || slot == null) return
    const place = (): void => {
      const r = row.getBoundingClientRect()
      const at = slot.getBoundingClientRect()
      // the card is scaled with the HUD: measure in its own, unscaled pixels
      const unscale = r.width > 0 ? row.offsetWidth / r.width : 1
      setPlacesPlusAt({ left: (at.left - r.left) * unscale, top: (at.top - r.top) * unscale })
    }
    place()
    const observer = new ResizeObserver(place)
    observer.observe(row)
    observer.observe(slot)
    return () => observer.disconnect()
  }, [showPlacesPlus])
  const confirmRemovePlace = (place: CommunityPlace): void => {
    void showConfirm({
      title: `Are you sure you want to delete [${place.title}] from [${community.name}]'s Places?`,
      body: "Photos and events associated with this Place won't appear on the Community's profile anymore.",
      confirmLabel: 'DELETE',
      cancelLabel: 'CANCEL'
    }).then((yes) => {
      if (!yes) return
      setRemoving((prev) => new Set(prev).add(place.id))
      onRemovePlace?.(community.id, place.id)
    })
  }
  const copyLink = (): void => {
    void navigator.clipboard?.writeText(communityLink(community.id)).then(
      () => showToast(LINK_COPIED),
      () => undefined
    )
  }
  // leaving is asked first, from the Joined button and from the menu; the card stays
  const askLeave = (): void => {
    void confirmLeave(community).then((yes) => {
      if (yes) onLeave(community.id)
    })
  }
  // The menu: the Notifications toggle for a member, Copy Link for everyone, Leave Community for a
  // moderator (a member leaves from Joined) and Delete Community for the owner, who cannot leave.
  const menuItems = (close: () => void): ContextMenuItem[] => {
    const then = (run: () => void) => (): void => {
      close()
      run()
    }
    const items: ContextMenuItem[] = []
    if (member && onNotifications != null) {
      items.push(
        {
          kind: 'toggle',
          label: 'Notifications',
          icon: <MaskIcon src={notificationIcon} size={18} />,
          checked: notifications?.subscribed !== false,
          disabled: notifications == null || notifications.subscribed == null || notifications.busy,
          onChange: onNotifications
        },
        { kind: 'separator' }
      )
    }
    items.push({ label: 'Copy Link', icon: <MaskIcon src={linkIcon} size={18} />, onClick: then(copyLink) })
    if (community.role === 'moderator') items.push({ kind: 'separator' }, { label: 'Leave Community', icon: <MaskIcon src={leaveIcon} size={18} />, onClick: then(askLeave) })
    if (community.role === 'owner' && onDelete != null) items.push({ kind: 'separator' }, { label: 'Delete Community', icon: <MaskIcon src={deleteIcon} size={18} />, danger: true, onClick: then(confirmDelete) })
    return items
  }
  // a private community shows its profile to members only
  const allowed = !isPrivate || member
  const showStream = inWorld && allowed && stream != null && (stream.live || stream.inStream || stream.canStart)

  return (
    // Just the card: the popup layer (PopupHost's ModalBackdrop) draws the scrim, DPI-scales it and animates
    // it in. stopPropagation keeps a click on the card from reaching the scrim (and closing it).
    <div className={styles.modal} onClick={(e) => e.stopPropagation()}>
      <div className={styles.main}>
        <header className={styles.header}>
          <div className={styles.thumb}>
            {/* a community with no picture, or one that does not load, shows the default one */}
            {showCover ? <img src={community.thumbnail} alt="" onError={() => setCoverFailed(true)} /> : <img src={defaultThumbnail} alt="" />}
          </div>
          <div className={styles.headInfo}>
            <h2 className={styles.name} title={community.name}>{community.name}</h2>
            <div className={styles.meta}>
              {isPrivate ? <MaskIcon src={privateIcon} width={10.54} height={13.84} /> : <MaskIcon src={publicIcon} size={13.18} />}
              <span>{isPrivate ? 'Private' : 'Public'}</span>
              <span className={styles.bar} />
              {community.visibility === 'unlisted' && (
                <>
                  <span>Unlisted</span>
                  <span className={styles.bar} />
                </>
              )}
              <Button variant="inline" className={styles.membersCount} onClick={() => setTab('members')}><b>{compact(community.membersCount)}</b> Members</Button>
            </div>
            {community.description && <Description text={community.description} />}
            {error && <p className={styles.error} role="alert">{error}</p>}
          </div>
          <div className={styles.headActions}>
            {/* chat, edit, the membership button, the invite's answers, the menu */}
            {member && inWorld && (
              <Button appearance="hud" size="bare" variant="clear" className={styles.squareBtn} aria-label="Open chat" onClick={onOpenChat}>
                <MaskIcon src={chatIcon} size={24} />
              </Button>
            )}
            {(community.role === 'owner' || community.role === 'moderator') && onEdit != null && (
              <Button appearance="hud" size="bare" variant="clear" className={styles.squareBtn} aria-label="Edit Community" onClick={onEdit}>
                <MaskIcon src={editIcon} size={18} />
              </Button>
            )}
            {inviteId != null ? null : community.role === 'member' ? (
              <Button appearance="hud" size="bare" variant="clear" className={`${styles.wideBtn} ${styles.joined}`} aria-label="Joined, Leave" onClick={askLeave}>
                <span className={styles.joinedIdle}><MaskIcon src={checkIcon} size={20} /> Joined</span>
                <span className={styles.joinedHover}><MaskIcon src={leaveIcon} size={24} /> Leave</span>
              </Button>
            ) : member ? null : isPrivate && community.pendingRequestId != null ? (
              <Button appearance="hud" size="bare" variant="clear" className={`${styles.wideBtn} ${styles.requestBtn} ${styles.faintBtn}`} aria-label="Cancel join request" onClick={() => onCancelRequest(community.id, community.pendingRequestId!)}>
                Cancel Request
              </Button>
            ) : isPrivate ? (
              <Button appearance="hud" size="bare" variant="clear" className={`${styles.wideBtn} ${styles.requestBtn} ${styles.outlinedBtn}`} onClick={() => onRequestToJoin(community.id)}>Request to Join</Button>
            ) : (
              <Button appearance="hud" size="bare" variant="clear" className={`${styles.wideBtn} ${styles.outlinedBtn} ${styles.joinBtn}`} onClick={() => onJoin(community.id)}>Join</Button>
            )}
            {inviteId != null && (
              <>
                <Button
                  appearance="hud"
                  size="bare"
                  variant="clear"
                  className={`${styles.wideBtn} ${styles.faintBtn}`}
                  onClick={() =>
                    void confirmRejectInvite(community).then((yes) => {
                      if (!yes) return
                      onRejectInvite?.(community.id, inviteId)
                      // the card goes with the invite
                      onClose()
                    })
                  }
                >
                  REJECT INVITE
                </Button>
                <Button appearance="hud" size="bare" variant="clear" className={`${styles.wideBtn} ${styles.acceptBtn}`} onClick={() => onAcceptInvite?.(community.id, inviteId)}>ACCEPT INVITE</Button>
              </>
            )}
            <KebabMenu
              label="More"
              items={menuItems}
              trigger={(props) => (
                <Button {...props} appearance="hud" size="bare" variant="clear" className={styles.squareBtn} data-ui-sound="menu">
                  <MaskIcon src={menuIcon} width={6} height={24} />
                </Button>
              )}
            />
          </div>
        </header>

        {!allowed && <div className={styles.privateDivider} />}
        {allowed && (
          <div ref={tabsRow} className={styles.tabsRow}>
            <Tabs variant="underline" className={styles.tabs} items={tabItems} value={tab} onChange={setTab} aria-label="Community sections" />
            {showPlacesPlus && (
              <Button
                appearance="hud"
                size="bare"
                variant="clear"
                className={styles.placesPlus}
                data-placed={placesPlusAt != null || undefined}
                style={placesPlusAt != null ? ({ '--plus-x': `${placesPlusAt.left}px`, '--plus-y': `${placesPlusAt.top}px` } as CSSProperties) : undefined}
                aria-label="Add place"
                onClick={onEdit}
              >
                <Plus size={14} />
              </Button>
            )}
          </div>
        )}

        {allowed && tab === 'members' && memberTabs.length > 1 && <MemberTabs tabs={memberTabs} value={shownTab} requests={requestsCount} onChange={openMemberTab} />}
        <div className={styles.tabScroll}>
        <div ref={scroller} className={styles.tabBody}>
          {!allowed ? (
            <div className={styles.sectionEmpty}>
              <EmptyState icon={<img src={privateImage} alt="" className={styles.sectionEmptyImage} />} title={PRIVATE_TITLE} subtitle={PRIVATE_TEXT} />
            </div>
          ) : tab === 'announcements' ? (
            <Announcements
              posts={posts}
              role={community.role}
              locked={isPrivate && !member}
              me={me}
              onLoadMore={() => onLoadMorePosts?.()}
              onPost={(content) => onPost?.(content)}
              onDelete={(postId) => onDeletePost?.(postId)}
              onLike={(postId, like) => onLikePost?.(postId, like)}
            />
          ) : tab === 'members' && memberTabs.length > 1 && shownTab !== 'members' ? (
            <>
              {(() => {
                const read = sections[shownTab]
                if (read == null) return <MemberSkeleton />
                // a list that could not be read says so, rather than claiming there is nothing in it
                if (read.failed === true) {
                  return (
                    <EmptyState
                      variant="inline"
                      tone="error"
                      title={SECTION_LOAD_ERROR}
                      actions={[{ label: 'RETRY', variant: 'outline', onClick: () => onLoadSection?.(shownTab) }]}
                    />
                  )
                }
                if (read.members.length === 0) {
                  const empty = SECTION_EMPTY[shownTab]
                  return (
                    <div className={styles.sectionEmpty}>
                      <EmptyState icon={<img src={empty.image} alt="" className={styles.sectionEmptyImage} />} title={empty.title} subtitle={empty.body} />
                    </div>
                  )
                }
                return (
                  <>
                    <div className={styles.memberGrid}>
                      {read.members.map((m) => (
                        <MemberRow
                          key={m.address}
                          member={m}
                          self={noControls(m.address)}
                          busy={acting.has(m.address)}
                          menuOpen={menuFor === m.address}
                          actions={rowActions(shownTab, m)}
                          onView={() => onViewProfile(m.address)}
                          onMenu={(anchor) => {
                            setMenuFor(m.address)
                            onMemberMenu(m, anchor, [], () => setMenuFor(null))
                          }}
                        />
                      ))}
                    </div>
                    <MoreRows count={read.members.length} total={read.total} loadingMore={read.loadingMore === true} onLoadMore={() => onLoadMoreSection?.(shownTab)} />
                  </>
                )
              })()}
            </>
          ) : tab === 'members' ? (
            <>
            {members == null || members.loading ? (
              <MemberSkeleton />
            ) : members.failed === true ? (
              <EmptyState variant="inline" tone="error" title={SECTION_LOAD_ERROR} actions={[{ label: 'RETRY', variant: 'outline', onClick: () => onLoadMembers?.() }]} />
            ) : members.members.length > 0 ? (
              <>
                <div className={styles.memberGrid}>
                  {members.members.map((m) => (
                    <MemberRow
                      key={m.address}
                      member={m}
                      self={noControls(m.address)}
                      relationship={relationship(m.address) ?? m.friendship ?? 'none'}
                      busy={acting.has(m.address)}
                      menuOpen={menuFor === m.address}
                      onView={() => onViewProfile(m.address)}
                      onFriend={(action) => onFriend(m, action)}
                      onMenu={(anchor) => openMemberMenu(m, anchor)}
                    />
                  ))}
                </div>
                <MoreRows count={members.members.length} total={members.total} loadingMore={members.loadingMore} onLoadMore={() => onLoadMoreMembers?.()} />
              </>
            ) : <div className={styles.empty}>No members to show.</div>}
            </>
          ) : loading ? (
            tab === 'places' ? (
              <Loading count={3} className={styles.loadingPlace} list={styles.placeGrid} />
            ) : (
              <Loading count={12} className={styles.loadingPhoto} list={styles.photoGrid} />
            )
          ) : detail.failed === true ? (
            // the photos are those of the places, so both tabs wait on that read
            <EmptyState variant="inline" tone="error" title={SECTION_LOAD_ERROR} actions={[{ label: 'RETRY', variant: 'outline', onClick: () => onReloadDetail?.() }]} />
          ) : tab === 'places' ? (
            detail.places.length > 0 || (canModify && onEdit != null) ? (
              <div className={styles.placeGrid}>
                {canModify && onEdit != null && <AddPlaceTile onClick={onEdit} />}
                {detail.places.map((p) => (
                  <PlaceCard
                    key={p.id}
                    place={p}
                    onDelete={canModify && p.isMine === true && onRemovePlace != null ? () => confirmRemovePlace(p) : undefined}
                    deleting={removing.has(p.id)}
                    onTravelled={onClose}
                  />
                ))}
              </div>
            ) : (
              <div className={styles.sectionEmpty}>
                <EmptyState icon={<img src={placesEmptyImage} alt="" className={styles.sectionEmptyImage} />} title={NO_PLACES} />
              </div>
            )
          ) : (
            <Photos photos={photos} manager={canModify} onOpen={onOpenPhoto} onLoadMore={onLoadMorePhotos} onRetry={onRetryPhotos} onEdit={onEdit} />
          )}
        </div>
        <ScrollThumb target={scroller} className={styles.tabThumb} />
        </div>
      </div>

      <aside className={styles.events}>
        {showStream && stream != null && (
          <section className={styles.stream} aria-label="Voice Stream">
            <div className={styles.eventsHead}>Voice Stream</div>
            {stream.live || stream.inStream ? (
              <div className={styles.streamLive}>
                <span className={styles.streamCount}><b>{stream.participants}</b> Listening</span>
                {stream.inStream ? (
                  <>
                    <Button appearance="hud" size="sm" variant="secondary" onClick={stream.onListening}><MaskIcon src={listeningIcon} size={14} /> LISTENING</Button>
                    <Button appearance="hud" size="sm" variant="secondary" onClick={stream.onLeave}><MaskIcon src={endStreamIcon} size={14} /> Leave stream</Button>
                  </>
                ) : (
                  <Button appearance="hud" size="sm" variant="accent" aria-label="Join stream" disabled={stream.pending} onClick={stream.onJoin}><MaskIcon src={joinStreamIcon} size={14} /> JOIN STREAM</Button>
                )}
              </div>
            ) : (
              <Button appearance="hud" size="bare" variant="clear" className={styles.streamStart} aria-label="Start stream" disabled={stream.pending} onClick={stream.onStart}>
                <MaskIcon src={streamIcon} size={24} /> START COMMUNITY VOICE STREAM
              </Button>
            )}
          </section>
        )}
        <div className={styles.eventsTitle}>
          <div className={styles.eventsHead}>Upcoming Events</div>
          {canModify && onCreateEvent != null && (
            <Button appearance="hud" size="bare" variant="clear" className={styles.eventsPlus} aria-label="Create event" onClick={onCreateEvent}>
              <img src={addPlaceIcon} alt="" className={styles.eventsPlusIcon} />
            </Button>
          )}
        </div>
        <div className={styles.eventsScroll}>
        <div ref={eventsScroller} className={styles.eventsList}>
          {!allowed ? (
            <EmptyState className={`${styles.eventsEmpty} ${styles.eventsPrivate}`} icon={<img src={eventsEmptyImage} alt="" className={styles.sectionEmptyImage} />} subtitle={PRIVATE_EVENTS_TEXT} />
          ) : events == null || events.loading ? (
            <Loading count={3} className={styles.loadingEvent} />
          ) : events.failed === true ? (
            <EmptyState variant="inline" tone="error" title={SECTION_LOAD_ERROR} actions={[{ label: 'RETRY', variant: 'outline', onClick: () => onLoadEvents?.() }]} />
          ) : events.events.length > 0 ? (
            <>
              {events.events.map((e) => (
                <EventRow key={e.id} event={e} onTravelled={onClose} />
              ))}
              {events.events.length < events.total && <LoadMore count={events.events.length} onVisible={() => onLoadMoreEvents?.()} />}
              {events.loadingMore && (
                <div className={styles.eventsMore}>
                  <Spinner variant="thin" size={20} />
                </div>
              )}
            </>
          ) : (
            <EmptyState
              className={styles.eventsEmpty}
              icon={<img src={eventsEmptyImage} alt="" className={styles.eventsEmptyImage} />}
              title={NO_EVENTS}
              subtitle={
                // events are linked on the site's form; the Edit form is where a community's links are kept
                canModify && onEdit != null ? (
                  <Button variant="inline" onClick={onEdit}>
                    {LINK_EVENT_HINT}
                  </Button>
                ) : undefined
              }
            />
          )}
        </div>
        <ScrollThumb target={eventsScroller} className={styles.eventsThumb} />
        </div>
      </aside>

      <button type="button" className={styles.close} aria-label="Close" onClick={onClose}>×</button>
    </div>
  )
}

/** Reads live community data + the pending detail from the session and renders the card. Mirrors
 *  ProfileCard/Passport: the popup closure captures only the static id; everything reactive (detail
 *  arriving async, membership/role changing) comes from useSession(), so the popup content re-renders
 *  in place — never a frozen snapshot from when it was opened. */
function CommunityModalContainer({ communityId, onClose }: { communityId: string; onClose: () => void }): React.JSX.Element | null {
  const session = useSession()
  const { communities, friends, chat, voiceChat } = session
  const { loadDetail } = communities
  const [viewing, setViewing] = useState<number | null>(null)
  const photos = communities.photos?.id === communityId ? communities.photos : null
  const viewed = viewing != null ? photos?.photos[viewing] : undefined
  usePhotoViewer(
    photos != null && viewing != null && viewed != null
      ? {
          photos: photos.photos,
          index: viewing,
          meta: session.gallery.metas[viewed.id],
          // other players' photos: nothing to publish or delete
          canEdit: false,
          onIndex: (index) => {
            setViewing(index)
            if (index >= photos.photos.length - PHOTOS_AHEAD) communities.loadMorePhotos()
          },
          onLoadMeta: session.gallery.loadPhoto,
          loadWearables: session.gallery.loadWearables,
          onClose: () => setViewing(null),
          onViewPerson: (u) => openPassport(u.address),
          onJumpIn: (place) => {
            const outcome = travelToPhoto(place, session.map)
            if (outcome === 'refused') return
            setViewing(null)
            if (outcome === 'sent' && communities.open) communities.toggle()
            onClose()
          }
        }
      : null
  )
  // the photos were read again (the card's places changed): the viewer does not come back by itself
  useEffect(() => {
    if (viewing != null && viewed == null) setViewing(null)
  }, [viewing, viewed])

  const { fetch } = communities
  // My Communities and the browse grid only hold what the Communities page read; a card opened
  // from elsewhere (the chat's "View Community") has its community fetched by id. Every opening
  // reads the community again, with the user's pending invite and request: one listed earlier can
  // have changed since (an invite arrived, a request was accepted).
  const community =
    communities.list.find((c) => c.id === communityId) ??
    communities.browse.items.find((c) => c.id === communityId) ??
    communities.cards[communityId]
  useEffect(() => {
    fetch(communityId)
  }, [fetch, communityId])
  const { cardOpen } = communities
  useEffect(() => {
    cardOpen(communityId)
    return () => cardOpen(null)
  }, [cardOpen, communityId])
  // a private community's members, places, events and announcements are read only by its members
  // (the service refuses anyone else): none of them is asked for until the community is known and
  // the user may see it, and all of them once they are in
  const { loadMembers, loadPosts, loadEvents } = communities
  const readable = community != null && (community.privacy !== 'private' || isMemberRole(community.role))
  useEffect(() => {
    if (readable) loadDetail(communityId)
  }, [loadDetail, communityId, readable])
  useEffect(() => {
    if (readable) loadMembers(communityId)
  }, [loadMembers, communityId, readable])
  useEffect(() => {
    if (readable) loadPosts(communityId)
  }, [loadPosts, communityId, readable])
  useEffect(() => {
    if (readable) loadEvents(communityId)
  }, [loadEvents, communityId, readable])
  const eventActions = useEventActions()

  // only a failed read of the community is said on the card; any other failure was toasted. A
  // private community is not read by id by someone outside it either, so its card shows what the
  // grid gave it and that refusal is not an error
  const failure = communities.error?.id === communityId ? communities.error : null
  const error = failure?.action === 'fetch' && (community == null || readable) ? failure.message : null
  // a member's card reads whether they receive the community's notifications, for the menu's toggle
  const { loadNotifications } = communities
  const isMember = community != null && isMemberRole(community.role)
  useEffect(() => {
    if (isMember) loadNotifications(communityId)
  }, [loadNotifications, communityId, isMember])
  // deleted: the card goes with it
  const gone = communities.deleted === communityId
  useEffect(() => {
    if (gone) onClose()
  }, [gone, onClose])
  if (!community) {
    // not fetched yet, or gone from the list while open; a failed fetch says so instead of nothing
    if (error == null) return null
    return (
      <div className={styles.modal} onClick={(e) => e.stopPropagation()}>
        <p className={styles.error} role="alert">{error}</p>
        <button type="button" className={styles.close} aria-label="Close" onClick={onClose}>×</button>
      </div>
    )
  }

  const detail = communities.detail != null && communities.detail.id === communityId ? communities.detail : null
  const live = voiceChat.active.find((c) => c.communityId === communityId)
  // starting or joining the stream closes the card: the stream's own panel takes over
  const openStream = (action: Parameters<typeof streamAct>[1]): void => {
    streamAct(voiceChat, action)
    if (streamGate(voiceChat.state, voiceChat.guest).allowed) onClose()
  }
  const stream = {
    live: streamLive(voiceChat, communityId, community.voiceChatStatus?.isActive),
    inStream: inCommunityStream(voiceChat.state, communityId),
    canStart: community.role === 'owner' || community.role === 'moderator',
    pending: streamPending(voiceChat.state),
    participants: live?.participantCount ?? community.voiceChatStatus?.participantCount ?? 0,
    onStart: () => openStream({ op: 'startCommunityCall', communityId }),
    onJoin: () => openStream({ op: 'joinCommunityCall', communityId }),
    onListening: onClose,
    onLeave: () => voiceChat.act({ op: 'leaveCall' })
  }

  return (
    <CommunityModal
      stream={stream}
      community={community}
      detail={detail}
      onReloadDetail={() => loadDetail(communityId)}
      members={communities.members?.id === communityId ? communities.members : null}
      onLoadMembers={() => communities.loadMembers(communityId)}
      onLoadMoreMembers={communities.loadMoreMembers}
      error={error}
      failure={failure}
      inWorld={session.phase === 'world'}
      notifications={communities.notifications?.id === communityId ? communities.notifications : null}
      onNotifications={(subscribed) => communities.setNotifications(communityId, subscribed)}
      onJoin={communities.join}
      onRequestToJoin={communities.requestToJoin}
      onCancelRequest={communities.cancelRequest}
      onLeave={communities.leave}
      me={session.profile.data ?? null}
      relationship={(address) => (friends.available && !friends.loading ? relationshipOf(friends, address) : undefined)}
      onFriend={(member, action) => {
        const user = { address: member.address, name: member.name, picture: member.picture }
        if (action === 'add') openFriendRequest('send', user)
        else if (action === 'accept') openFriendRequest('accept', user)
        else if (action === 'cancel') friends.act('cancel', member.address)
        else void confirmUnblock(splitName(member.name).base).then((ok) => ok && friends.act('unblock', member.address))
      }}
      onViewProfile={(address) => openPassport(address)}
      onMemberMenu={(member, anchor, actions, closed) =>
        openMemberMenu(member, anchor, getHudScale() || 1, {
          communityActions: actions,
          inWorld: session.phase === 'world',
          // a chat or a call opens the conversation, so the card closes first
          onMessage: (address) => {
            onClose()
            chat.openConversation(address)
          },
          onCall: (address) => {
            onClose()
            startCallWith(session, address)
          },
          onClose: closed
        })
      }
      onMemberAction={communities.memberAction}
      onEdit={() => openCommunityEditModal(community)}
      onDelete={communities.remove}
      onRemovePlace={communities.removePlace}
      onAcceptInvite={(id, inviteId) => communities.manageRequest(id, inviteId, 'accepted')}
      onRejectInvite={(id, inviteId) => communities.manageRequest(id, inviteId, 'rejected')}
      sections={communities.memberSections}
      onLoadSection={(section) => communities.loadMemberSection(communityId, section)}
      onLoadMoreSection={(section) => communities.loadMoreMemberSection(communityId, section)}
      onManageRequest={(m, intention) => communities.manageRequest(communityId, m.requestId, intention, m.address)}
      onUnban={(m) => communities.unban(communityId, m.address)}
      photos={photos}
      onOpenPhoto={setViewing}
      onLoadMorePhotos={communities.loadMorePhotos}
      onRetryPhotos={communities.retryPhotos}
      posts={communities.posts?.id === communityId ? communities.posts : null}
      onLoadMorePosts={communities.loadMorePosts}
      events={communities.events?.id === communityId ? communities.events : null}
      onLoadEvents={() => communities.loadEvents(communityId)}
      onLoadMoreEvents={communities.loadMoreEvents}
      onCreateEvent={() => eventActions.createEvent(false, communityId)}
      onPost={(content) => communities.createPost(communityId, content)}
      onDeletePost={(postId) => communities.deletePost(communityId, postId)}
      onLikePost={(postId, like) => communities.likePost(communityId, postId, like)}
      onOpenChat={() => {
        onClose()
        chat.openCommunity({ id: community.id, name: community.name, thumbnail: community.thumbnail ?? '', role: community.role })
      }}
      onClose={onClose}
    />
  )
}

/** Open a community's detail modal as a popup; returns the close handle. `onClose` fires exactly once
 *  whichever way the popup goes away (× button, Leave, Escape, scrim-click) — the caller (CommunitiesPage)
 *  uses it to clear its own "which community is open" state, so re-selecting the same community after
 *  closing it still opens (a same-value setState wouldn't otherwise re-trigger the opening effect). */
export function openCommunityModal(communityId: string, onClose: () => void): () => void {
  return openPopup((close) => <CommunityModalContainer communityId={communityId} onClose={close} />, { onClose })
}
