// The Events page's and the lobby's data: their requests to the bridge (signed reads of the events
// service, the reminder on an event, the places events are held at) and their answers, kept in one
// store.

import { useCallback, useEffect, useMemo, useReducer, useRef } from 'react'
import { showToast } from '../../design/Toast'
import type { LoginDriver } from '@explorer-core/engine/driver'
import type { EventData, GetEventsRequest, SceneToPage } from '@explorer-core/engine/protocol'
import { nextRequestId } from '@explorer-core/engine/requestIds'
import { calendarRange, dayRange, startOfDay, sameDay } from './eventFormat'
import { emptyEventsStore, eventsReducer, placeIds, type EventsQuery, type EventsStore } from './eventsStore'

/** How long a request waits for the bridge's answer before it counts as failed. A late answer
 *  still applies, except to what lays out the calendar and the day grid (their events and the
 *  highlighted ones): Retry is on screen by then, and a layout that changes under the pointer
 *  would move it or put a card where the click meant for it lands. For the same reason the
 *  highlighted ones answered after the calendar failed are read as none. */
export const EVENTS_REPLY_TIMEOUT_MS = 10_000
export const HIGHLIGHTED_EVENTS_LIMIT = 10

const LOAD_ERROR = 'There was an error loading events. Please try again.'
const LIVE_LOAD_ERROR = 'There was an error loading live events. Please try again.'
const REMINDER_ERROR = 'There was an error changing your interest on the event. Please try again.'

export interface EventsData {
  store: EventsStore
  loadCalendar: (startDay: Date, days: number, withHighlighted: boolean) => void
  loadDay: (day: Date) => void
  loadLobby: () => void
  /** Set or clear the user's reminder; the store changes when the service confirms. */
  setAttending: (event: EventData, attending: boolean) => void
  /** Hold the events an open community card lists (a first page replaces the card's list, a later
   *  one joins it), so the detail and the reminder work on them. No list of the Events page or the
   *  lobby changes. */
  holdCommunity: (events: EventData[], append: boolean) => void
  /** Drops what the Events page read; the lobby's list and the community card's stay. */
  clear: () => void
  /** Drops everything, the lobby's list and requests in flight included. */
  resetAll: () => void
}

type Pending = { request: number; timer: ReturnType<typeof setTimeout> | null }

export function useEventsData(driverRef: React.RefObject<LoginDriver | null>, onReminderSet?: (event: EventData) => void): EventsData & { onMessage: (msg: SceneToPage) => void } {
  const [store, dispatch] = useReducer(eventsReducer, undefined, emptyEventsStore)
  const storeRef = useRef(store)
  storeRef.current = store
  const waiting = useRef<Partial<Record<EventsQuery, Pending>>>({})
  // the calendar's error is on screen until its next read: a carousel arriving now would move its Retry
  const rangeFailed = useRef(false)
  // a reminder in flight outlives the page that sent it, which can drop its event from the store
  const reminderTimers = useRef(new Map<string, { timer: ReturnType<typeof setTimeout>; event: EventData }>())
  // reminders that ran out of time: the service may still confirm them
  const reminderLate = useRef(new Map<string, EventData>())
  const onReminderSetRef = useRef(onReminderSet)
  onReminderSetRef.current = onReminderSet

  const fail = useCallback((query: EventsQuery): void => {
    if (query === 'range') rangeFailed.current = true
    dispatch({ type: 'failed', query })
    // the banner is optional: without it the calendar shows one more day
    if (query === 'range' || query === 'day') showToast(LOAD_ERROR, { tone: 'error' })
    else if (query === 'live') showToast(LIVE_LOAD_ERROR, { tone: 'error' })
  }, [])

  const stop = useCallback((query: EventsQuery): void => {
    const pending = waiting.current[query]
    if (pending?.timer != null) clearTimeout(pending.timer)
    delete waiting.current[query]
  }, [])

  const read = useCallback(
    (query: EventsQuery, params: Omit<GetEventsRequest, 'kind' | 'request'>): void => {
      stop(query)
      if (query === 'range') rangeFailed.current = false
      const request = nextRequestId()
      const pending: Pending = { request, timer: null }
      pending.timer = setTimeout(() => {
        pending.timer = null
        if (query === 'range' || query === 'day' || query === 'highlighted') delete waiting.current[query]
        fail(query)
      }, EVENTS_REPLY_TIMEOUT_MS)
      waiting.current[query] = pending
      dispatch({ type: 'loading', query })
      driverRef.current?.send({ kind: 'getEvents', request, ...params })
    },
    [driverRef, fail, stop]
  )

  const loadCalendar = useCallback(
    (startDay: Date, days: number, withHighlighted: boolean): void => {
      read('range', calendarRange(startDay, days))
      if (sameDay(startDay, startOfDay(new Date()))) read('live', { list: 'live' })
      else {
        stop('live')
        dispatch({ type: 'idle', query: 'live' })
      }
      if (withHighlighted) read('highlighted', { list: 'highlight', limit: HIGHLIGHTED_EVENTS_LIMIT, offset: 0 })
    },
    [read, stop]
  )

  const loadDay = useCallback((day: Date): void => read('day', dayRange(day)), [read])
  const loadLobby = useCallback((): void => read('lobby', {}), [read])

  const settleReminder = useCallback((eventId: string, attending: boolean, failed: boolean, timedOut = false): void => {
    const sent = reminderTimers.current.get(eventId)
    let event: EventData
    if (sent == null) {
      // the answer to a reminder that timed out: its error has shown, a success still applies
      const late = reminderLate.current.get(eventId)
      reminderLate.current.delete(eventId)
      if (late == null || failed) return
      event = late
    } else {
      clearTimeout(sent.timer)
      reminderTimers.current.delete(eventId)
      if (timedOut) reminderLate.current.set(eventId, sent.event)
      event = sent.event
    }
    const before = storeRef.current.byId[eventId] ?? event
    dispatch({ type: 'attendingDone', eventId, attending, failed })
    if (failed) showToast(REMINDER_ERROR, { tone: 'error' })
    else onReminderSetRef.current?.({ ...before, attending })
  }, [])

  const setAttending = useCallback(
    (event: EventData, attending: boolean): void => {
      if (reminderTimers.current.has(event.id)) return
      reminderLate.current.delete(event.id)
      reminderTimers.current.set(event.id, {
        timer: setTimeout(() => settleReminder(event.id, attending, true, true), EVENTS_REPLY_TIMEOUT_MS),
        event
      })
      dispatch({ type: 'attendingSent', eventId: event.id })
      driverRef.current?.send({ kind: 'setEventAttending', eventId: event.id, attending })
    },
    [driverRef, settleReminder]
  )

  const readPlaces = useCallback(
    (events: EventData[]): void => {
      const unknown = placeIds(events).filter((id) => storeRef.current.places[id] == null)
      if (unknown.length > 0) driverRef.current?.send({ kind: 'getEventPlaces', request: nextRequestId(), placeIds: unknown })
    },
    [driverRef]
  )

  const holdCommunity = useCallback(
    (events: EventData[], append: boolean): void => {
      dispatch({ type: 'community', events, append })
      readPlaces(events)
    },
    [readPlaces]
  )

  const clear = useCallback((): void => {
    for (const query of Object.keys(waiting.current) as EventsQuery[]) if (query !== 'lobby') stop(query)
    rangeFailed.current = false
    dispatch({ type: 'reset' })
  }, [stop])
  const dispose = useCallback((): void => {
    for (const query of Object.keys(waiting.current) as EventsQuery[]) stop(query)
    reminderTimers.current.forEach(({ timer }) => clearTimeout(timer))
    reminderTimers.current.clear()
    reminderLate.current.clear()
    rangeFailed.current = false
  }, [stop])
  const resetAll = useCallback((): void => {
    dispose()
    dispatch({ type: 'resetAll' })
  }, [dispose])

  const onMessage = useCallback(
    (msg: SceneToPage): void => {
      if (msg.kind === 'events') {
        const query = (Object.keys(waiting.current) as EventsQuery[]).find((q) => waiting.current[q]?.request === msg.request)
        if (query == null) return
        const pending = waiting.current[query]
        const timedOut = pending?.timer == null
        if (pending?.timer != null) clearTimeout(pending.timer)
        if (pending != null) pending.timer = null
        if (msg.failed === true) {
          // a request that already ran out of time has shown its error
          if (!timedOut) fail(query)
          return
        }
        const events = query === 'highlighted' && rangeFailed.current ? [] : msg.events
        dispatch({ type: 'loaded', query, events })
        readPlaces(events)
      } else if (msg.kind === 'eventAttending') {
        settleReminder(msg.eventId, msg.attending, msg.failed === true)
      } else if (msg.kind === 'eventPlaces') {
        // optional: without a place the detail names the event's scene
        if (msg.failed !== true) dispatch({ type: 'places', places: msg.places })
      }
    },
    [fail, settleReminder, readPlaces]
  )

  useEffect(() => dispose, [dispose])

  return useMemo(
    () => ({ store, loadCalendar, loadDay, loadLobby, setAttending, holdCommunity, clear, resetAll, onMessage }),
    [store, loadCalendar, loadDay, loadLobby, setAttending, holdCommunity, clear, resetAll, onMessage]
  )
}
