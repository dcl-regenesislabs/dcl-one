import { useEffect, useState, type ReactNode } from 'react'
import {
  GeneralAddToCalendar,
  GeneralCopy,
  GeneralJumpIn,
  GeneralLive,
  GeneralMapPin,
  GeneralPlayers,
  GeneralPublic,
  GeneralReminderOff,
  GeneralReminderOn
} from '../../../foundations/icons'
import { Button } from '../../../components/Button/Button'
import {
  CardActionButton,
  CardActionLink
} from '../../../components/CardActionButton/CardActionButton'
import { EventCardHost } from '../../../components/EventCard/EventCard'
import { Modal, type ModalProps } from '../../../components/Modal/Modal'
import { hostOf } from './cards'
import type { EventCardCreator, EventCardTime, JumpIn, RemindControl } from './types'
import { useEventsCopy } from './locale'
import styles from './DetailModal.module.css'

const reminderActionSize = { size: 'md', viewport: 'responsive' } as const

type Location = { label: string; world: boolean; jumpIn?: JumpIn }

type EventDetailModalProps = {
  title: string
  image: string | null
  live: boolean
  /** The start under the title, for an event that is not live. */
  when?: EventCardTime
  creator?: EventCardCreator
  location: Location
  description?: string
  schedule?: EventCardTime & { recurrence?: string }
  jumpIn?: JumpIn
  remind?: RemindControl
  calendarHref?: string
  shareUrl?: string
  mobileNavigation?: boolean
  actions?: ReactNode
  feedback?: ReactNode
  desktopDetailClose?: ModalProps['desktopDetailClose']
  onClose: () => void
}

type PlaceDetailModalProps = {
  title: string
  image: string | null
  creator?: EventCardCreator
  location: Location
  description?: string
  users?: number
  jumpIn?: JumpIn
  shareUrl: string
  desktopDetailClose?: ModalProps['desktopDetailClose']
  onClose: () => void
}

/** Copies the share link; says so for a moment, or shows the link when the clipboard refuses. */
function CopyLink({ url, responsive = false }: { url: string; responsive?: boolean }) {
  const { text } = useEventsCopy()
  const [state, setState] = useState<'idle' | 'copied' | 'failed'>('idle')
  useEffect(() => {
    if (state !== 'copied') return
    const timer = setTimeout(() => setState('idle'), 2000)
    return () => clearTimeout(timer)
  }, [state])
  function copy() {
    if (!navigator.clipboard) {
      setState('failed')
      return
    }
    void navigator.clipboard.writeText(url).then(
      () => setState('copied'),
      () => setState('failed')
    )
  }
  return (
    <>
      <CardActionButton
        appearance="toggle"
        size={responsive ? 'md' : 'lg'}
        viewport={responsive ? 'responsive' : 'desktop'}
        aria-label={text('Copy link')}
        icon={<GeneralCopy aria-hidden="true" />}
        onClick={copy}
      />
      <span
        role="status"
        className={state === 'idle' ? styles.visuallyHidden : styles.actionNotice}
      >
        {state === 'copied'
          ? text('Copied!')
          : state === 'failed'
            ? text('Copy this link: {url}', { url })
            : ''}
      </span>
    </>
  )
}

function CalendarLink({ href, responsive }: { href: string; responsive: boolean }) {
  const { text } = useEventsCopy()
  return (
    <CardActionLink
      href={href}
      target="_blank"
      rel="noopener noreferrer"
      aria-label={text('Add to calendar')}
      appearance="toggle"
      size={responsive ? 'md' : 'lg'}
      viewport={responsive ? 'responsive' : 'desktop'}
      icon={<GeneralAddToCalendar aria-hidden="true" />}
    />
  )
}

function LocationChip({ location }: { location: Location }) {
  const { text } = useEventsCopy()
  const icon = location.world ? (
    <GeneralPublic size={18} aria-hidden="true" />
  ) : (
    <GeneralMapPin size={18} aria-hidden="true" />
  )
  if (!location.jumpIn) {
    return (
      <span className={styles.location}>
        {icon}
        {location.label}
      </span>
    )
  }
  return (
    <a
      className={styles.location}
      href={location.jumpIn.href}
      onClick={location.jumpIn.onJumpIn}
      aria-label={text('Jump In – {location}', { location: location.label })}
    >
      {icon}
      {location.label}
    </a>
  )
}

function JumpInButton({ jumpIn }: { jumpIn: JumpIn }) {
  const { text } = useEventsCopy()
  return (
    <Button
      size="lg"
      href={jumpIn.href}
      onClick={jumpIn.onJumpIn}
      trailingIcon={<GeneralJumpIn size={20} aria-hidden="true" />}
    >
      {text('Jump In')}
    </Button>
  )
}

/** The cover with its title and actions over its bottom. The dialog's own hidden title names it. */
function Hero({
  title,
  image,
  kicker,
  children
}: {
  title: string
  image: string | null
  /** The line above the title: the live badge or the start. */
  kicker?: ReactNode
  children: ReactNode
}) {
  return (
    <div className={styles.hero}>
      {image ? <img className={styles.heroImage} src={image} alt="" /> : null}
      <div className={styles.heroShade} aria-hidden="true" />
      <div className={styles.heroContent}>
        {kicker ? <div className={styles.kicker}>{kicker}</div> : null}
        <p className={styles.title} aria-hidden="true">
          {title}
        </p>
        {children}
      </div>
    </div>
  )
}

/** An event's detail: hero with its actions, then what to expect and the schedule. */
function EventDetailModal(props: EventDetailModalProps) {
  const { text } = useEventsCopy()
  const {
    live,
    when,
    creator,
    location,
    description,
    schedule,
    jumpIn,
    remind,
    calendarHref,
    shareUrl
  } = props
  const reminder = live ? undefined : remind
  const reminderSet = reminder?.active && !reminder.pending
  const ReminderIcon = reminderSet ? GeneralReminderOn : GeneralReminderOff
  return (
    <Modal
      layout="detail"
      title={props.title}
      closeLabel={text('Close')}
      mobileBackLabel={props.mobileNavigation ? text('Back to Events') : undefined}
      className={props.mobileNavigation ? styles.page : undefined}
      desktopDetailClose={props.desktopDetailClose}
      onClose={props.onClose}
      image={
        <Hero
          title={props.title}
          image={props.image}
          kicker={
            live ? (
              <span className={styles.liveBadge}>
                <GeneralLive size={16} aria-hidden="true" />
                {text('LIVE')}
              </span>
            ) : when ? (
              <time className={styles.when} dateTime={when.dateTime}>
                {when.label}
              </time>
            ) : null
          }
        >
          <div className={styles.meta}>
            {creator ? <EventCardHost creator={hostOf(creator)} byLabel={text('By')} /> : null}
            <LocationChip location={location} />
          </div>
          <div className={styles.actions}>
            {live && jumpIn ? <JumpInButton jumpIn={jumpIn} /> : null}
            {reminder ? (
              <Button
                {...reminderActionSize}
                variant={reminder.active ? 'primary' : 'secondaryLight'}
                startIcon={<ReminderIcon aria-hidden="true" />}
                aria-pressed={reminder.active}
                aria-disabled={reminder.pending}
                onClick={reminder.onToggle}
              >
                {text('Remind me')}
              </Button>
            ) : null}
            {calendarHref ? (
              <CalendarLink href={calendarHref} responsive={Boolean(reminder)} />
            ) : null}
            {shareUrl ? <CopyLink url={shareUrl} responsive={Boolean(reminder)} /> : null}
            {props.actions}
            {reminder ? (
              <span
                role="status"
                className={reminderSet ? styles.actionNotice : styles.visuallyHidden}
              >
                {reminderSet ? text('Reminder set') : ''}
              </span>
            ) : null}
          </div>
        </Hero>
      }
    >
      <div className={styles.body}>
        {props.feedback}
        {description ? (
          <>
            <h3 className={styles.label}>{text('What to expect')}</h3>
            <p className={styles.description}>{description}</p>
          </>
        ) : null}
        {description && schedule ? <hr className={styles.divider} /> : null}
        {schedule ? (
          <>
            <h3 className={styles.label}>{text('Schedule')}</h3>
            <p className={styles.schedule}>
              <time dateTime={schedule.dateTime}>{schedule.label}</time>
            </p>
            {schedule.recurrence ? (
              <p className={styles.recurrence}>{schedule.recurrence}</p>
            ) : null}
          </>
        ) : null}
        {jumpIn ? (
          <div className={styles.bottomJump}>
            <JumpInButton jumpIn={jumpIn} />
          </div>
        ) : null}
      </div>
    </Modal>
  )
}

/** A place's detail: hero with Jump In, then about, location and who is there now. */
function PlaceDetailModal(props: PlaceDetailModalProps) {
  const { text } = useEventsCopy()
  const { creator, location, description, users, jumpIn, shareUrl } = props
  return (
    <Modal
      layout="detail"
      title={props.title}
      closeLabel={text('Close')}
      mobileBackLabel={text('Back to Events')}
      className={styles.page}
      desktopDetailClose={props.desktopDetailClose}
      onClose={props.onClose}
      image={
        <Hero title={props.title} image={props.image}>
          {creator ? (
            <div className={styles.meta}>
              <EventCardHost creator={hostOf(creator)} byLabel={text('By')} />
            </div>
          ) : null}
          <div className={styles.actions}>
            {jumpIn ? <JumpInButton jumpIn={jumpIn} /> : null}
            <CopyLink url={shareUrl} />
          </div>
        </Hero>
      }
    >
      <div className={styles.body}>
        {description ? (
          <>
            <h3 className={styles.label}>{text('About this place')}</h3>
            <p className={styles.description}>{description}</p>
            <hr className={styles.divider} />
          </>
        ) : null}
        <h3 className={styles.label}>{location.world ? text('World') : text('Location')}</h3>
        <p className={styles.metaText}>
          {location.world ? (
            <GeneralPublic size={18} aria-hidden="true" />
          ) : (
            <GeneralMapPin size={18} aria-hidden="true" />
          )}
          {location.label}
        </p>
        {users ? (
          <>
            <hr className={styles.divider} />
            <p className={styles.metaText}>
              <GeneralPlayers size={18} aria-hidden="true" />
              {text(users === 1 ? '{count} person here now' : '{count} people here now', {
                count: users
              })}
            </p>
          </>
        ) : null}
      </div>
    </Modal>
  )
}

export { EventDetailModal, PlaceDetailModal }
export type { EventDetailModalProps, PlaceDetailModalProps }
