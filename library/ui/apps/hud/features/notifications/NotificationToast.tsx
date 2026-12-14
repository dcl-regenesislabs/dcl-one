// New-notification toast: the notifications the bridge's poll reports, shown one at a time for
// TOAST_MS each in arrival order, like unity-explorer's NewNotificationController. Imperative like
// design/Toast: queueNotificationToasts() from the session, <NotificationToastHost/> mounted once.
// Clicking a toast opens where it leads (a friend request, a passport) or the notifications panel.
// A gift's toast takes its turn in the same queue and is drawn as the gift pill, at the top centre.
// A friend request, an accepted one, a badge, a completed Credits goal and a gift each show with a
// sound of their own; the other toasts are silent.

import { EventEntry, eventEntryBadge } from '@dcl/one-ui'
import { useEffect, useSyncExternalStore } from 'react'
import type { AppNotification, UiSound } from '@explorer-core/engine/protocol'
import type { ChatState, EngineSession, FriendsState, NotificationsState, VoiceChatSession } from '../session/useEngineSession'
import { useOptionalSession } from '../session/SessionContext'
import type { OpenExternalUrl } from '../gallery/reelActions'
import { giftOf } from '../gifting/GiftReceivedPopup'
import { GiftToast } from '../gifting/GiftToast'
import { ago, banTarget, communityTarget, friendshipTarget, giftTarget, referralTarget, rewardTarget, tipTarget, streamTarget, summarize } from './summary'
import styles from './NotificationToast.module.css'

export const TOAST_MS = 5000

const TOAST_SOUNDS: Readonly<Record<string, UiSound>> = {
  social_service_friendship_request: 'toastFriendRequest',
  social_service_friendship_accepted: 'toastFriendAccepted',
  badge_granted: 'toastReward',
  credits_goal_completed: 'toastReward'
}

/** The sound a notification's toast shows with, if it has one. */
function toastSound(n: AppNotification): UiSound | null {
  if (giftOf(n) != null) return 'toastGift'
  return Object.hasOwn(TOAST_SOUNDS, n.type) ? TOAST_SOUNDS[n.type] : null
}

let queue: AppNotification[] = []
let current: AppNotification | null = null
let timer: ReturnType<typeof setTimeout> | undefined
const listeners = new Set<() => void>()
const emit = (): void => listeners.forEach((l) => l())

function showNext(): void {
  clearTimeout(timer)
  current = queue[0] ?? null
  queue = queue.slice(1)
  if (current != null) timer = setTimeout(showNext, TOAST_MS)
  emit()
}

/** Queue toasts in the order given (oldest first). */
export function queueNotificationToasts(list: AppNotification[]): void {
  if (list.length === 0) return
  queue = [...queue, ...list]
  if (current == null) showNext()
  else emit()
}

/** Drop the toast on screen and everything waiting (logout). */
export function clearNotificationToasts(): void {
  clearTimeout(timer)
  queue = []
  current = null
  emit()
}

const subscribe = (cb: () => void): (() => void) => {
  listeners.add(cb)
  return () => listeners.delete(cb)
}
const getSnapshot = (): AppNotification | null => current

export function NotificationToastHost({
  notifications,
  friends,
  voiceChat,
  chat,
  platformBan,
  openExternalUrl
}: {
  notifications: NotificationsState
  friends?: FriendsState
  voiceChat?: VoiceChatSession
  chat?: ChatState
  platformBan?: Pick<EngineSession['platformBan'], 'recheck'>
  openExternalUrl?: OpenExternalUrl
}): React.JSX.Element | null {
  const n = useSyncExternalStore(subscribe, getSnapshot)
  const playSound = useOptionalSession()?.playSound
  const shown = n?.id
  const sound = n != null ? toastSound(n) : null
  // once per toast, as it shows
  useEffect(() => {
    if (shown != null && sound != null) playSound?.(sound)
  }, [shown, sound, playSound])
  if (n == null) return null
  const { title, body, image, fitImage } = summarize(n)
  const target = friendshipTarget(n, friends) ?? tipTarget(n) ?? giftTarget(n) ?? rewardTarget(n) ?? referralTarget(n) ?? streamTarget(n, voiceChat, chat) ?? communityTarget(n) ?? banTarget(n, platformBan, openExternalUrl)
  const open = (): void => {
    showNext()
    if (target != null) target()
    else if (!notifications.open) notifications.toggle()
  }
  const label = body != null ? `${title}. ${body}` : title
  const eventBadge = eventEntryBadge(n.type)
  if (eventBadge) {
    return (
      <div className={styles.host} aria-live="polite">
        <EventEntry
          key={n.id}
          variant="floating"
          badge={eventBadge}
          title={title}
          description={body}
          image={image}
          time={ago(n.timestamp)}
          openLabel={label}
          onOpen={open}
          onDismiss={showNext}
        />
      </div>
    )
  }
  const gift = giftOf(n)
  if (gift != null) {
    return (
      <div className={styles.hostCentre} aria-live="polite">
        <GiftToast key={n.id} gift={gift} label={label} onClick={open} />
      </div>
    )
  }
  return (
    <div className={styles.host} aria-live="polite">
      <button
        key={n.id}
        type="button"
        className={styles.toast}
        aria-label={label}
        onClick={open}
      >
        <span className={styles.thumb}>{image ? <img className={fitImage ? `${styles.img} ${styles.fit}` : styles.img} src={image} alt="" /> : <span className={styles.dot} />}</span>
        <span className={styles.info}>
          <span className={styles.title}>{title}</span>
          {body && <span className={styles.body}>{body}</span>}
        </span>
      </button>
    </div>
  )
}
