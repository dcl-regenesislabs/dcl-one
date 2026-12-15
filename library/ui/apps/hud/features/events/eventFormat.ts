// What the Events page shows of an event and where its links lead: day and time labels, the
// range a calendar reads, the card an event gets, and its share, calendar and jump links.

import type { EventData, EventPlace } from '@explorer-core/engine/protocol'
import { BASE_DOMAIN } from '@hud-host'
import { withUtm } from '@explorer-core/lib/utm'

const WEEKDAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday']
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec']
const MINUTE = 60 * 1000
const HOUR = 60 * MINUTE
const DAY = 24 * HOUR

const two = (n: number): string => String(n).padStart(2, '0')

export function startOfDay(date: Date): Date {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate())
}

/** Local midnight `days` calendar days from `day` (a day is not always 24 hours). */
export function addDays(day: Date, days: number): Date {
  return new Date(day.getFullYear(), day.getMonth(), day.getDate() + days)
}

export function sameDay(a: Date, b: Date): boolean {
  return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate()
}

export function dayKey(day: Date): string {
  return `${day.getFullYear()}-${two(day.getMonth() + 1)}-${two(day.getDate())}`
}

/** "Tue, Sep 08". */
function shortDay(date: Date): string {
  return `${WEEKDAYS[date.getDay()].slice(0, 3)}, ${MONTHS[date.getMonth()]} ${two(date.getDate())}`
}

/** "4:05PM". */
function clock(date: Date): string {
  const h = date.getHours()
  return `${h % 12 === 0 ? 12 : h % 12}:${two(date.getMinutes())}${h < 12 ? 'AM' : 'PM'}`
}

/** "04:05pm". */
function paddedClock(date: Date): string {
  const h = date.getHours()
  return `${two(h % 12 === 0 ? 12 : h % 12)}:${two(date.getMinutes())}${h < 12 ? 'am' : 'pm'}`
}

export function dayLabel(day: Date, now: Date = new Date()): string {
  const today = startOfDay(now)
  if (sameDay(day, today)) return 'Today'
  if (sameDay(day, addDays(today, 1))) return 'Tomorrow'
  return shortDay(day)
}

/** What an event's links and their analytics read of it: the lobby's cards carry this much of an event. */
export type EventLinkSource = Pick<
  EventData,
  'id' | 'name' | 'description' | 'live' | 'world' | 'server' | 'x' | 'y' | 'next_start_at' | 'next_finish_at' | 'duration' | 'highlighted'
>

/** When the event next starts, or null when the service gave no date. */
export function eventStart(event: Pick<EventData, 'next_start_at'>): Date | null {
  const at = event.next_start_at != null ? Date.parse(event.next_start_at) : NaN
  return Number.isNaN(at) ? null : new Date(at)
}

/** A live event's "Started 3 hour ago"; else its start, as "4:00PM" or "TUE, SEP 08 @ 4:00PM". */
export function eventTimeText(event: EventData, onlyHours: boolean, now: Date = new Date()): string {
  const start = eventStart(event)
  if (start == null) return ''
  if (event.live) {
    const elapsed = now.getTime() - start.getTime()
    if (elapsed >= DAY) return `Started ${Math.trunc(elapsed / DAY)} day ago`
    if (elapsed >= HOUR) return `Started ${Math.trunc(elapsed / HOUR)} hour ago`
    return `Started ${Math.trunc(elapsed / MINUTE)} min ago`
  }
  return (onlyHours ? clock(start) : `${shortDay(start)} @ ${clock(start)}`).toUpperCase()
}

export function eventDayText(event: EventData): string {
  const start = eventStart(event)
  return start == null ? '' : shortDay(start).toUpperCase()
}

/** One occurrence of a recurrent event: "Wednesday, Aug 30 from 04:00pm to 05:00pm (UTC-3)";
 *  a zone off the hour reads "UTC+5:30". */
export function scheduleText(start: Date, durationMs: number): string {
  const end = new Date(start.getTime() + durationMs)
  const offset = -start.getTimezoneOffset()
  const minutes = Math.abs(offset) % 60
  const zone = `UTC${offset >= 0 ? '+' : '-'}${Math.trunc(Math.abs(offset) / 60)}${minutes > 0 ? `:${two(minutes)}` : ''}`
  return `${WEEKDAYS[start.getDay()]}, ${MONTHS[start.getMonth()]} ${two(start.getDate())} from ${paddedClock(start)} to ${paddedClock(end)} (${zone})`
}

export function scheduleDates(event: EventData): Date[] {
  const next = eventStart(event)
  if (next == null) return []
  return event.recurrent_dates
    .map((d) => new Date(d))
    .filter((d) => !Number.isNaN(d.getTime()) && d.getTime() >= next.getTime())
}

/** A date as the events service takes it in `from` and `to`: UTC, to the second. */
export function rangeParam(date: Date): string {
  return `${date.toISOString().slice(0, 19)}Z`
}

/** The range a calendar of `days` days from `startDay` reads. It starts a day early; the page
 *  drops what falls before `startDay`. */
export function calendarRange(startDay: Date, days: number): { from: string; to: string } {
  return { from: rangeParam(addDays(startDay, -1)), to: rangeParam(new Date(addDays(startDay, days).getTime() - 1000)) }
}

export function dayRange(day: Date): { from: string; to: string } {
  return { from: rangeParam(day), to: rangeParam(new Date(addDays(day, 1).getTime() - 1000)) }
}

export type EventCardSize = 'big' | 'small'

/** An event gets the big card when it is highlighted, live, reminded, or held by a community the
 *  user is a member of. `reminded` is the reminder as it was when the list was read. */
export function eventCardSize(event: EventData, reminded: boolean, inMemberCommunity: boolean): EventCardSize {
  return event.highlighted || event.live || reminded || inMemberCommunity ? 'big' : 'small'
}

/** How many empty slots follow a column's cards: a big card fills one slot, a small one half. */
export function columnOccupancy(sizes: EventCardSize[]): number {
  return sizes.reduce((sum, size) => sum + (size === 'big' ? 1 : 0.5), 0)
}
export function emptySlotCount(occupancy: number): number {
  if (occupancy <= 0.5) return 3
  if (occupancy <= 1.5) return 2
  return 1
}
export const SCROLL_ARROWS_OCCUPANCY = 1.5


const out = (url: string, campaign = 'discover'): string => `${withUtm(url)}&utm_campaign=${campaign}`

/** The site's new-event form; with `communityId`, the form for an event that community holds. */
export function createEventUrl(communityId?: string): string {
  const form = `https://${BASE_DOMAIN}/whats-on/new-event`
  return communityId == null ? out(form) : out(`${form}?community_id=${encodeURIComponent(communityId)}`, 'communities')
}

/** The link that drops a visitor at the event's place, crediting `referrer` (the sharer's address). */
export function eventJumpLink(event: EventLinkSource, referrer: string | null): string {
  const link = event.world ? `https://${BASE_DOMAIN}/jump/?realm=${encodeURIComponent(event.server ?? '')}` : `https://${BASE_DOMAIN}/jump/?position=${event.x},${event.y}`
  return referrer != null && referrer !== '' ? `${link}&referrer=${encodeURIComponent(referrer)}` : link
}

/** What "Copy link" copies: the jump link while the event is live, else its page. */
export function eventCopyLink(event: EventLinkSource, referrer: string | null): string {
  return event.live ? eventJumpLink(event, referrer) : `https://${BASE_DOMAIN}/whats-on/?id=${encodeURIComponent(event.id)}`
}

export function eventShareUrl(event: EventLinkSource, referrer: string | null): string {
  return out(`https://twitter.com/intent/tweet?text=${encodeURIComponent(event.name)}&hashtags=DCLPlace&url=${encodeURIComponent(eventCopyLink(event, referrer))}`)
}

const calendarStamp = (date: Date): string => `${date.toISOString().slice(0, 19).replace(/[-:]/g, '')}Z`

export function eventCalendarUrl(event: EventLinkSource, referrer: string | null, start?: Date): string | null {
  const from = start ?? eventStart(event)
  if (from == null) return null
  const finish = event.next_finish_at != null ? Date.parse(event.next_finish_at) : NaN
  const to = start != null || Number.isNaN(finish) ? new Date(from.getTime() + (event.duration ?? 0)) : new Date(finish)
  const details = `${event.description ?? ''}\n\njump in: ${eventJumpLink(event, referrer)}`
  return out(
    `https://calendar.google.com/calendar/r/eventedit?text=${encodeURIComponent(event.name)}&details=${encodeURIComponent(details)}&dates=${calendarStamp(from)}/${calendarStamp(to)}`
  )
}

export function eventPlaceText(event: EventData, place: EventPlace | undefined): string {
  if (place == null) return `${event.scene_name ?? ''} (${event.x},${event.y})`
  if (event.world) return `${place.title} (${place.world_name ?? ''})`
  return `${place.title} (${event.x},${event.y})`
}


export function eventAnalytics(event: EventLinkSource): Record<string, unknown> {
  return { event_id: event.id, event_name: event.name, event_coords: `(${event.x}, ${event.y})`, highlighted: event.highlighted }
}
