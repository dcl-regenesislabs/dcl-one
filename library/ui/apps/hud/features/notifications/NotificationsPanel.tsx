// React notifications panel — the list the bridge scene fetches on world entry and on open, plus
// the new ones its poll pushes (`notificationsNew`). Title/body/image come from `summary.ts`.
// Mark-all-read clears the badge and persists through the bridge's signed PUT.

import { EventEntry, NotificationsPanel as SharedNotificationsPanel, eventEntryBadge } from '@dcl/one-ui'
import { ControlButton } from '../../design'
import type { AppNotification } from '@explorer-core/engine/protocol'
import type { ChatState, EngineSession, FriendsState, NotificationsState, VoiceChatSession } from '../session/useEngineSession'
import type { OpenExternalUrl } from '../gallery/reelActions'
import { openCommunityModal } from '../communities/CommunityModal'
import { trackCommunityProfileClick } from '@explorer-core/features/communities/analytics'
import emptyArt from '../../../../assets/notifications-empty.webp'
import { ago, banTarget, communityTarget, friendshipTarget, giftTarget, referralTarget, rewardTarget, tipTarget, streamTarget, summarize } from './summary'
import styles from './NotificationsPanel.module.css'

// The kind badge on the thumbnail's corner, marking each notification: a
// rosette for badges and rewards, a person for friendships and communities, a bell for the rest.
// The community the empty inbox suggests, as the Sites inbox does.
const FOUNDATION_COMMUNITY_ID = 'e99471aa-31c4-4952-abf6-99905445f43b'

function EmptyInbox({ onOpenCommunity }: { onOpenCommunity: () => void }): React.JSX.Element {
  return (
    <div className={styles.empty}>
      <img className={styles.emptyArt} src={emptyArt} width={120} height={120} alt="" />
      <h3 className={styles.emptyTitle}>No Notifications Yet</h3>
      <p className={styles.emptyText}>
        Say hi 👋, join the{' '}
        <button type="button" className={styles.emptyLink} onClick={onOpenCommunity}>
          Decentraland Foundation Community
        </button>
        , or drop into an event—this space will come to life.
      </p>
    </div>
  )
}

function KindBadge({ type }: { type: string }): React.JSX.Element {
  const kind = /badge|reward|credit/.test(type) ? 'award' : /friend|communit|tip|referral/.test(type) ? 'person' : 'bell'
  return (
    <span className={styles.kind} aria-hidden="true">
      <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
        {kind === 'award' && (
          <>
            <circle cx="7" cy="5.2" r="3.4" />
            <path d="M4.9 8.2 4 12.6l3-1.5 3 1.5-.9-4.4" />
          </>
        )}
        {kind === 'person' && (
          <>
            <circle cx="7" cy="4.6" r="2.4" />
            <path d="M2.4 12.2c.5-2.4 2.3-3.7 4.6-3.7s4.1 1.3 4.6 3.7" />
          </>
        )}
        {kind === 'bell' && <path d="M3.4 9.8V6.3a3.6 3.6 0 0 1 7.2 0v3.5l1 1.2H2.4l1-1.2zM5.9 12.6h2.2" />}
      </svg>
    </span>
  )
}

function NotificationRow({
  n,
  friends,
  voiceChat,
  chat,
  platformBan,
  openExternalUrl
}: {
  n: AppNotification
  friends?: FriendsState
  voiceChat?: VoiceChatSession
  chat?: ChatState
  platformBan?: Pick<EngineSession['platformBan'], 'recheck'>
  openExternalUrl?: OpenExternalUrl
}): React.JSX.Element {
  const { title, body, image, fitImage } = summarize(n)
  const eventBadge = eventEntryBadge(n.type)
  if (eventBadge) {
    const entry = <EventEntry variant="explorer" badge={eventBadge} title={title} description={body} time={ago(n.timestamp)} image={image} unread={!n.read} />
    // a community's new event opens that community's card
    const onOpenCommunity = communityTarget(n)
    if (onOpenCommunity == null) return entry
    return (
      <div className={styles.clickable} role="button" tabIndex={0} onClick={onOpenCommunity} onKeyDown={(e) => { if (e.key === 'Enter') onOpenCommunity() }}>
        {entry}
      </div>
    )
  }
  const onOpen = friendshipTarget(n, friends) ?? tipTarget(n) ?? giftTarget(n) ?? rewardTarget(n) ?? referralTarget(n) ?? streamTarget(n, voiceChat, chat) ?? communityTarget(n) ?? banTarget(n, platformBan, openExternalUrl)
  return (
    <div
      className={`${styles.row} ${onOpen ? styles.clickable : ''}`.trim()}
      role={onOpen ? 'button' : undefined}
      tabIndex={onOpen ? 0 : undefined}
      onClick={onOpen}
      onKeyDown={onOpen ? (e) => { if (e.key === 'Enter') onOpen() } : undefined}
    >
      <div className={styles.thumb}>
        <span className={styles.thumbFrame}>{image ? <img className={fitImage ? `${styles.img} ${styles.fit}` : styles.img} src={image} alt="" /> : <span className={styles.dot} />}</span>
        <KindBadge type={n.type} />
      </div>
      <div className={styles.info}>
        <span className={styles.title}>{title}</span>
        {body && <span className={styles.bodyText}>{body}</span>}
        <span className={styles.time}>{ago(n.timestamp)}</span>
      </div>
      {!n.read && <span className={styles.unreadDot} aria-label="unread" />}
    </div>
  )
}

export function NotificationsPanel({
  notifications,
  friends,
  voiceChat,
  chat,
  platformBan,
  openExternalUrl,
  anchor = 'rail'
}: {
  notifications: NotificationsState
  /** Docked by the sidebar in-world; dropped under the lobby's bell (left of a Close in-world). */
  anchor?: 'rail' | 'lobby' | 'lobbyInWorld'
  /** Makes friendship notifications open the request, the friends panel or the passport. */
  friends?: FriendsState
  /** Makes a community stream notification join the stream. */
  voiceChat?: VoiceChatSession
  /** A stream notification opens the community's chat. */
  chat?: ChatState
  /** Makes a platform ban notification check the ban again. */
  platformBan?: Pick<EngineSession['platformBan'], 'recheck'>
  /** Opens a ban warning's Support page in the system browser on native. */
  openExternalUrl?: OpenExternalUrl
}): React.JSX.Element | null {
  if (!notifications.open) return null
  return (
    <div className={`${styles.root} ${anchor === 'rail' ? '' : styles[anchor]}`.trim()}>
      <SharedNotificationsPanel
        product="explorer"
        title="Notifications"
        actions={
          <>
            {notifications.unread > 0 && (
              <button type="button" className={styles.markRead} onClick={notifications.markAllRead}>
                Mark all read
              </button>
            )}
            <ControlButton variant="solid" className={styles.closeGlyph} aria-label="Close notifications" onClick={notifications.toggle}>
              ×
            </ControlButton>
          </>
        }
      >
      <div className={styles.body}>
        {notifications.list.length === 0 ? (
          <EmptyInbox
            onOpenCommunity={() => {
              notifications.toggle()
              trackCommunityProfileClick(FOUNDATION_COMMUNITY_ID)
              openCommunityModal(FOUNDATION_COMMUNITY_ID, () => undefined)
            }}
          />
        ) : (
          notifications.list.map((n) => <NotificationRow key={n.id} n={n} friends={friends} voiceChat={voiceChat} chat={chat} platformBan={platformBan} openExternalUrl={openExternalUrl} />)
        )}
      </div>
      </SharedNotificationsPanel>
    </div>
  )
}
