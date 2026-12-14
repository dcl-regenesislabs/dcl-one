import type { MouseEvent } from 'react'
import type { EventCardTime } from '../../../components/EventCard/EventCard'

/**
 * The /events sections use the large EventCard for Live Now (Genesis Plaza included) and day
 * columns, and the small EventCard for Upcoming and the phone's day list.
 */
type EventCardCreator = {
  name: string
  href?: string
  avatarUrl?: string
  /** Shows the Decentraland logo as the avatar, as the source does for Genesis Plaza. */
  foundation?: boolean
}

type EventCardData = {
  id: string
  title: string
  image: string | null
  /** The event or place detail; the whole card follows it. */
  href: string
  /** Runs before `href` is followed, so the page can open its detail in place. */
  onOpen?: (event: MouseEvent<HTMLAnchorElement>) => void
  users?: number
  /** Names the user count for assistive technology, e.g. "12 online". */
  usersLabel?: string
  creator?: EventCardCreator
}

/** Remind me for one event: signed by the member, toggled optimistically by the page. */
type RemindControl = {
  active: boolean
  pending: boolean
  onToggle: () => void
}

type JumpIn = {
  href: string
  onJumpIn?: (event: MouseEvent<HTMLAnchorElement>) => void
}

/** A currently running event in Live Now. */
type LiveEventCardProps = EventCardData & {
  time?: EventCardTime
  jumpIn?: JumpIn
}

/** Live Now's place when no event qualifies (Genesis Plaza): a large card without LIVE or a count. */
type LivePlaceCardProps = Omit<EventCardData, 'users' | 'usersLabel'> & {
  jumpIn?: JumpIn
}

/** Upcoming: an event starting within the day. */
type UpcomingEventCardProps = EventCardData & {
  time: EventCardTime
  remind?: RemindControl
  calendarHref?: string
}

/** The phone's day list: an Upcoming card that may be live, with its badges and JUMP IN. */
type DayListCardProps = UpcomingEventCardProps & {
  live?: boolean
  jumpIn?: JumpIn
}

/** All Events: an occurrence in either the day columns or the phone's day list. */
type ExperienceCardProps = EventCardData & {
  live: boolean
  time: EventCardTime
  remind?: RemindControl
  calendarHref?: string
  jumpIn?: JumpIn
}

/** My Events: one of the member's own events, opening its editor, with its review status over the cover. */
type MyEventCardProps = Omit<EventCardData, 'onOpen' | 'users' | 'usersLabel'> & {
  time: EventCardTime
  status: 'pending' | 'approved' | 'rejected'
}

export type {
  EventCardCreator,
  EventCardData,
  EventCardTime,
  ExperienceCardProps,
  DayListCardProps,
  JumpIn,
  LiveEventCardProps,
  LivePlaceCardProps,
  MyEventCardProps,
  RemindControl,
  UpcomingEventCardProps
}
