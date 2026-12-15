import { describe, expect, it } from 'vitest'
import { addDays, startOfDay } from '../../features/events/eventFormat'
import { calendarColumns, communityEvents, emptyEventsStore, eventsReducer, lobbyEvents, placeIds, type EventsStore } from '../../features/events/eventsStore'
import type { EventData } from '@explorer-core/engine/protocol'
import { eventAt } from './eventFixtures'

const now = new Date(2026, 8, 8, 12, 0, 0)
const today = startOfDay(now)
const at = (dayOffset: number, hour: number): Date => new Date(today.getFullYear(), today.getMonth(), today.getDate() + dayOffset, hour)

const loaded = (store: EventsStore, query: 'range' | 'live' | 'day' | 'highlighted' | 'lobby', events: EventData[]): EventsStore => eventsReducer(store, { type: 'loaded', query, events })
const ids = (columns: EventData[][]): string[][] => columns.map((c) => c.map((e) => e.id))

describe('events store', () => {
  it('puts each event under the local day it next starts on, and drops those before the first day', () => {
    const store = loaded(emptyEventsStore(), 'range', [eventAt('yesterday', at(-1, 23)), eventAt('a', at(0, 0)), eventAt('b', at(0, 23)), eventAt('c', at(2, 9)), eventAt('late', at(5, 1))])
    expect(ids(calendarColumns(store, today, 5, now))).toEqual([['a', 'b'], [], ['c'], [], []])
  })

  it('adds events live since an earlier day to today, after the live events that started today', () => {
    let store = loaded(emptyEventsStore(), 'range', [eventAt('liveToday', at(0, 11), { live: true }), eventAt('later', at(0, 20))])
    store = loaded(store, 'live', [eventAt('liveToday', at(0, 11), { live: true }), eventAt('liveSinceYesterday', at(-1, 9), { live: true })])
    expect(ids(calendarColumns(store, today, 2, now))).toEqual([['liveToday', 'liveSinceYesterday', 'later'], []])
    expect(ids(calendarColumns(store, addDays(today, 1), 2, now))).toEqual([[], []])
  })

  it('keeps one copy of an event for every list, so a reminder shows in each', () => {
    const event = eventAt('a', at(1, 10), { total_attendees: 2 })
    let store = loaded(loaded(emptyEventsStore(), 'range', [event]), 'day', [event])
    store = eventsReducer(store, { type: 'attendingSent', eventId: 'a' })
    expect(store.pending).toEqual(['a'])
    store = eventsReducer(store, { type: 'attendingDone', eventId: 'a', attending: true, failed: false })
    expect(store.pending).toEqual([])
    expect(store.byId.a).toMatchObject({ attending: true, total_attendees: 3 })
    expect(calendarColumns(store, today, 2, now)[1][0].attending).toBe(true)
  })

  it('leaves the reminder as it was when the service refuses', () => {
    let store = loaded(emptyEventsStore(), 'range', [eventAt('a', at(1, 10))])
    store = eventsReducer(eventsReducer(store, { type: 'attendingSent', eventId: 'a' }), { type: 'attendingDone', eventId: 'a', attending: true, failed: true })
    expect(store.pending).toEqual([])
    expect(store.byId.a.attending).toBe(false)
  })

  it('lists each place once', () => {
    expect(placeIds([eventAt('a', now, { place_id: 'p1' }), eventAt('b', now, { place_id: 'p1' }), eventAt('c', now), eventAt('d', now, { place_id: 'p2' })])).toEqual(['p1', 'p2'])
  })

  it("keeps the lobby's list, its events and their places when the Events page resets", () => {
    let store = loaded(emptyEventsStore(), 'lobby', [eventAt('lobby', at(0, 18), { place_id: 'p1', attending: true })])
    store = loaded(store, 'range', [eventAt('page', at(1, 10), { place_id: 'p2' })])
    store = eventsReducer(store, { type: 'places', places: [{ id: 'p1', title: 'One', world_name: null, base_position: '0,0' }, { id: 'p2', title: 'Two', world_name: null, base_position: '1,1' }] })
    store = eventsReducer(store, { type: 'reset' })
    expect(lobbyEvents(store).map((e) => e.id)).toEqual(['lobby'])
    expect(Object.keys(store.byId)).toEqual(['lobby'])
    expect(Object.keys(store.places)).toEqual(['p1'])
    expect(store.remindedWhenRead).toEqual(['lobby'])
    expect(store.queries.range.status).toBe('idle')
  })

  it("drops the lobby's list and its reminders on a sign-out", () => {
    let store = loaded(emptyEventsStore(), 'lobby', [eventAt('lobby', at(0, 18), { place_id: 'p1', attending: true })])
    store = eventsReducer(store, { type: 'attendingSent', eventId: 'lobby' })
    store = eventsReducer(store, { type: 'resetAll' })
    expect(store).toEqual(emptyEventsStore())
  })

  it('keeps showing the lobby list while it reads again and after the read fails', () => {
    let store = loaded(emptyEventsStore(), 'lobby', [eventAt('a', at(0, 18))])
    store = eventsReducer(store, { type: 'loading', query: 'lobby' })
    expect(lobbyEvents(store).map((e) => e.id)).toEqual(['a'])
    store = eventsReducer(store, { type: 'failed', query: 'lobby' })
    expect(store.queries.lobby).toEqual({ status: 'failed', ids: ['a'] })
  })

  // A community card's events join the store for the detail and the reminder only.
  describe('a community card\'s events', () => {
    const page = (store: EventsStore, events: EventData[], append = false): EventsStore => eventsReducer(store, { type: 'community', events, append })

    it('are held by id without changing what the calendar, the day, the banner or the lobby list', () => {
      let store = loaded(emptyEventsStore(), 'range', [eventAt('a', at(0, 10), { attending: true })])
      store = loaded(store, 'lobby', [eventAt('l', at(0, 11))])
      const before = store
      store = page(store, [eventAt('c1', at(0, 12), { attending: true, live: true }), eventAt('c2', at(1, 9))])
      expect(Object.keys(store.byId).sort()).toEqual(['a', 'c1', 'c2', 'l'])
      expect(communityEvents(store).map((e) => e.id)).toEqual(['c1', 'c2'])
      expect(store.queries).toBe(before.queries)
      expect(store.remindedWhenRead).toBe(before.remindedWhenRead)
      expect(ids(calendarColumns(store, today, 2, now))).toEqual([['a'], []])
      expect(lobbyEvents(store).map((e) => e.id)).toEqual(['l'])
    })

    it('join the list a page at a time, each once', () => {
      let store = page(emptyEventsStore(), [eventAt('c1', at(0, 12)), eventAt('c2', at(1, 9))])
      store = page(store, [eventAt('c2', at(1, 9)), eventAt('c3', at(2, 9))], true)
      expect(communityEvents(store).map((e) => e.id)).toEqual(['c1', 'c2', 'c3'])
    })

    it('show a reminder set on one', () => {
      let store = page(emptyEventsStore(), [eventAt('c1', at(1, 12))])
      store = eventsReducer(store, { type: 'attendingDone', eventId: 'c1', attending: true, failed: false })
      expect(communityEvents(store)[0].attending).toBe(true)
    })

    it('go when another card\'s first page replaces them, except those a list still shows', () => {
      const shared = eventAt('shared', at(0, 10))
      let store = loaded(emptyEventsStore(), 'range', [shared])
      store = page(store, [shared, eventAt('c1', at(0, 12))])
      store = page(store, [eventAt('d1', at(0, 13))])
      expect(Object.keys(store.byId).sort()).toEqual(['d1', 'shared'])
      expect(communityEvents(store).map((e) => e.id)).toEqual(['d1'])
    })

    it('stay when the Events page closes', () => {
      let store = loaded(emptyEventsStore(), 'range', [eventAt('a', at(0, 10))])
      store = page(store, [eventAt('c1', at(0, 12))])
      store = eventsReducer(store, { type: 'reset' })
      expect(Object.keys(store.byId)).toEqual(['c1'])
      expect(communityEvents(store).map((e) => e.id)).toEqual(['c1'])
    })
  })
})
