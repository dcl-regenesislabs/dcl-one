import { useState, type ReactNode } from 'react'
import {
  NotificationsDefault,
  NotificationsEventCancelled,
  NotificationsEventOneHour,
  NotificationsEventStarted
} from '../../foundations/icons/notifications'
import { GeneralCalendar } from '../../foundations/icons/general'
import { CloseButton } from '../CloseButton/CloseButton'
import styles from './EventEntry.module.css'

const eventIcons = {
  events_started: NotificationsEventStarted,
  events_starts_soon: NotificationsEventOneHour,
  event_approved: NotificationsEventStarted,
  event_created: NotificationsDefault,
  event_deleted: NotificationsEventCancelled,
  event_rejected: NotificationsEventCancelled,
  event_ended: NotificationsDefault
}

type EventNotificationType = keyof typeof eventIcons

export function eventEntryBadge(type: string | undefined) {
  if (type === undefined || !Object.hasOwn(eventIcons, type)) return undefined
  const Icon = eventIcons[type as EventNotificationType]
  return <Icon size={22} />
}

type ActionContent = { className: string | undefined; children: ReactNode }
type RenderLink = (content: ActionContent) => ReactNode

type EntryContent = {
  badge?: ReactNode
  title: string
  description?: string | undefined
  time: string
  image?: string | undefined
  className?: string
}

export type EventEntryProps = EntryContent &
  (
    | { variant: 'web'; unread: boolean; renderLink?: RenderLink | undefined }
    | { variant?: 'explorer'; unread: boolean }
    | { variant: 'floating'; onOpen: () => void; onDismiss: () => void; openLabel: string }
  )

function Thumbnail({ image }: { image?: string | undefined }) {
  const [failed, setFailed] = useState(false)
  return image && !failed ? (
    <img
      src={image}
      alt=""
      loading="lazy"
      referrerPolicy="no-referrer"
      onError={() => setFailed(true)}
    />
  ) : (
    <GeneralCalendar size={24} className={styles.thumbnailFallback} />
  )
}

/** Presents event notifications while the host owns links, read state and dismissal. */
export function EventEntry(props: EventEntryProps) {
  const { badge, title, description, time, image, className } = props
  const variant = props.variant ?? 'explorer'
  const unread = props.variant !== 'floating' && props.unread
  const body = (
    <>
      <span className={styles.media} aria-hidden="true">
        <span className={styles.thumbnail}>
          <Thumbnail key={image} image={image} />
        </span>
        {badge && <span className={styles.badge}>{badge}</span>}
      </span>
      <span className={styles.copy}>
        <strong className={styles.title}>{title}</strong>
        {description && <span className={styles.description}>{description}</span>}
        <small className={styles.time}>{time}</small>
      </span>
      {unread && <span className={styles.unread} role="img" aria-label="Unread" />}
    </>
  )
  return (
    <div className={[styles.root, className].filter(Boolean).join(' ')} data-event-entry={variant}>
      {props.variant === 'floating' ? (
        <>
          <button
            className={styles.row}
            type="button"
            aria-label={props.openLabel}
            onClick={props.onOpen}
          >
            {body}
          </button>
          <CloseButton
            variant="plain"
            className={styles.close}
            aria-label="Dismiss notification"
            onClick={props.onDismiss}
          />
        </>
      ) : props.variant === 'web' && props.renderLink ? (
        props.renderLink({ className: styles.row, children: body })
      ) : (
        <div className={styles.row}>{body}</div>
      )}
    </div>
  )
}
