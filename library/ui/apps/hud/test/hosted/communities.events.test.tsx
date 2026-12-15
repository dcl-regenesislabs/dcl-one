// The community card's Upcoming Events: the rows and what a press, the reminder, JUMP IN and Share
// do on them, the Create event button, the empty state, and the session's paging of the list.
import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { act, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { CommunityModal, LINK_EVENT_HINT, NO_EVENTS } from '../../features/communities/CommunityModal'
import { SessionProvider } from '../../features/session/SessionContext'
import { PopupHost, resetPopups } from '../../design'
import type { Community, EventData } from '@explorer-core/engine/protocol'
import type { CommunityEvents } from '../../features/session/useEngineSession'
import { emptyEventsStore } from '../../features/events/eventsStore'
import { createEventUrl, eventTimeText } from '../../features/events/eventFormat'
import { BASE_DOMAIN } from '@hud-host'
import { enterAsGuest, fakeSession, renderSession } from '../harness'
import { eventAt } from './eventFixtures'

afterEach(resetPopups)

const community = (over: Partial<Community> = {}): Community => ({
  id: 'c1',
  name: 'Builders',
  description: 'we build',
  membersCount: 12,
  role: 'member',
  ownerName: 'Owner',
  privacy: 'public',
  ...over
})

const soon = eventAt('soon', new Date(Date.now() + 3 * 60 * 60 * 1000), { name: 'Trivia Night', community_id: 'c1' })
const live = eventAt('live', new Date(Date.now() - 20 * 60 * 1000), { name: 'Open Mic', live: true, connected_addresses: ['0xa', '0xb'], x: 5, y: 6, community_id: 'c1' })

const listOf = (events: EventData[], over: Partial<CommunityEvents> = {}): CommunityEvents => ({ id: 'c1', events, total: events.length, loading: false, loadingMore: false, ...over })

function sessionWith(events: EventData[]) {
  const session = fakeSession()
  session.events = { ...session.events, data: { ...session.events.data, store: { ...emptyEventsStore(), byId: Object.fromEntries(events.map((e) => [e.id, e])), community: events.map((e) => e.id) } } }
  return session
}

function renderCard({ events, role = 'member', session = sessionWith(events?.events ?? []), bare = false }: { events: CommunityEvents | null; role?: string; session?: ReturnType<typeof fakeSession>; bare?: boolean }) {
  const spies = { onClose: vi.fn(), onEdit: vi.fn(), onCreateEvent: vi.fn(), onLoadMoreEvents: vi.fn() }
  const card = (
    <CommunityModal
      community={community({ role })}
      detail={{ kind: 'communityDetail', id: 'c1', places: [] }}
      events={events}
      onJoin={vi.fn()}
      onRequestToJoin={vi.fn()}
      onCancelRequest={vi.fn()}
      onLeave={vi.fn()}
      onOpenChat={vi.fn()}
      {...spies}
    />
  )
  render(
    bare ? (
      card
    ) : (
      <SessionProvider value={session}>
        <PopupHost />
        {card}
      </SessionProvider>
    )
  )
  return { session, ...spies }
}

const row = (name: string): HTMLElement => screen.getByRole('article', { name })

describe('community card events', () => {
  beforeEach(() => {
    vi.spyOn(window, 'open').mockReturnValue(null)
  })
  afterEach(() => vi.restoreAllMocks())

  it('shows when an event starts, and for a live one how long ago it started, the LIVE badge and who is there', () => {
    renderCard({ events: listOf([live, soon]) })
    expect(within(row('Trivia Night')).getByText(eventTimeText(soon, false))).toBeInTheDocument()
    expect(within(row('Trivia Night')).queryByText('LIVE')).toBeNull()
    expect(within(row('Open Mic')).getByText('Started 20 min ago')).toBeInTheDocument()
    expect(within(row('Open Mic')).getByText('LIVE')).toBeInTheDocument()
    expect(within(row('Open Mic')).getByLabelText('2 here now')).toBeInTheDocument()
  })

  it("opens the event's detail on a press", async () => {
    renderCard({ events: listOf([soon]) })
    await userEvent.click(screen.getByRole('button', { name: 'Event: Trivia Night' }))
    expect(screen.getByRole('dialog', { name: 'Trivia Night' })).toBeInTheDocument()
  })

  it('offers only the reminder and Share on an event to come, and sets the reminder', async () => {
    const { session } = renderCard({ events: listOf([soon]) })
    const buttons = within(row('Trivia Night'))
    expect(buttons.queryByRole('button', { name: 'JUMP IN' })).toBeNull()
    expect(buttons.queryByRole('button', { name: 'Add to calendar' })).toBeNull()
    expect(buttons.getByRole('button', { name: 'Remind me' })).toHaveTextContent('REMIND ME')
    expect(buttons.getByRole('button', { name: 'Share' })).toBeInTheDocument()
    await userEvent.click(buttons.getByRole('button', { name: 'Remind me' }))
    expect(session.events.data.setAttending).toHaveBeenCalledWith(soon, true)
  })

  it('offers JUMP IN on a live event; a jump that goes ahead closes the card and the Communities page', async () => {
    const session = sessionWith([live])
    session.communities = { ...session.communities, open: true, toggle: vi.fn() }
    vi.mocked(session.map.teleportToPlace).mockReturnValueOnce('refused').mockReturnValueOnce('sent')
    const { onClose } = renderCard({ events: listOf([live]), session })
    const buttons = within(row('Open Mic'))
    expect(buttons.queryByRole('button', { name: 'Remind me' })).toBeNull()
    await userEvent.click(buttons.getByRole('button', { name: 'JUMP IN' }))
    expect(session.map.teleportToPlace).toHaveBeenCalledWith(5, 6)
    expect(onClose).not.toHaveBeenCalled()
    expect(session.communities.toggle).not.toHaveBeenCalled()
    await userEvent.click(buttons.getByRole('button', { name: 'JUMP IN' }))
    expect(onClose).toHaveBeenCalledTimes(1)
    expect(session.communities.toggle).toHaveBeenCalledTimes(1)
  })

  it("closes the card when the jump is made from the event's detail", async () => {
    const { onClose } = renderCard({ events: listOf([live]) })
    await userEvent.click(screen.getByRole('button', { name: 'Event: Open Mic' }))
    await userEvent.click(within(screen.getByRole('dialog', { name: 'Open Mic' })).getByRole('button', { name: 'JUMP IN' }))
    expect(onClose).toHaveBeenCalledTimes(1)
    expect(screen.queryByRole('dialog', { name: 'Open Mic' })).toBeNull()
  })

  it('opens the Share menu from a row', async () => {
    renderCard({ events: listOf([soon]) })
    await userEvent.click(within(row('Trivia Night')).getByRole('button', { name: 'Share' }))
    expect(screen.getByText('Share on X')).toBeInTheDocument()
    expect(screen.getByText('Copy link')).toBeInTheDocument()
    expect(row('Trivia Night')).toHaveAttribute('data-menu-open')
  })

  it('shows static rows without a session', () => {
    renderCard({ events: listOf([soon, live]), bare: true })
    expect(row('Trivia Night')).toBeInTheDocument()
    expect(within(row('Open Mic')).getByText('LIVE')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Event: Trivia Night' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Share' })).toBeNull()
  })

  it('says it is loading until the first page arrives', () => {
    renderCard({ events: null })
    expect(screen.queryByText(NO_EVENTS)).toBeNull()
    expect(within(screen.getByRole('complementary')).getByRole('status', { name: 'Loading' })).toBeInTheDocument()
  })

  it.each(['owner', 'moderator'])('offers Create event to the %s', async (role) => {
    const { onCreateEvent } = renderCard({ events: listOf([soon]), role })
    await userEvent.click(screen.getByRole('button', { name: 'Create event' }))
    expect(onCreateEvent).toHaveBeenCalledTimes(1)
  })

  it('offers no Create event to a member', () => {
    renderCard({ events: listOf([soon]) })
    expect(screen.queryByRole('button', { name: 'Create event' })).toBeNull()
  })

  it('says a community has no events, and tells its owner where to link one: the line opens the Edit form', async () => {
    const { onEdit } = renderCard({ events: listOf([]), role: 'owner' })
    expect(screen.getByText(NO_EVENTS)).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: LINK_EVENT_HINT }))
    expect(onEdit).toHaveBeenCalledTimes(1)
  })

  it('says a community has no events to a member, without the line', () => {
    renderCard({ events: listOf([]) })
    expect(screen.getByText(NO_EVENTS)).toBeInTheDocument()
    expect(screen.queryByText(LINK_EVENT_HINT)).toBeNull()
  })
})

describe('create event link', () => {
  it("names the community and the communities campaign on a community's form", () => {
    const url = new URL(createEventUrl('c 1'))
    expect(`${url.origin}${url.pathname}`).toBe(`https://${BASE_DOMAIN}/whats-on/new-event`)
    expect(url.searchParams.get('community_id')).toBe('c 1')
    expect(url.searchParams.get('utm_campaign')).toBe('communities')
    expect(url.searchParams.get('utm_source')).not.toBeNull()
  })

  it('keeps the Events page link as it was', () => {
    const url = new URL(createEventUrl())
    expect(url.searchParams.get('community_id')).toBeNull()
    expect(url.searchParams.get('utm_campaign')).toBe('discover')
  })
})

describe('community events in the session', () => {
  const page = (from: number, count: number): EventData[] => Array.from({ length: count }, (_, i) => eventAt(`e${from + i}`, new Date(Date.now() + (from + i + 1) * 60 * 60 * 1000), { community_id: 'c1' }))

  it('reads the first page, then the next when asked, until every event is read', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadEvents('c1'))
    expect(h.driver.last('getCommunityEvents')).toEqual({ kind: 'getCommunityEvents', id: 'c1', page: 1 })
    expect(h.session().communities.events).toMatchObject({ id: 'c1', loading: true, events: [] })
    act(() => h.session().communities.loadMoreEvents())
    expect(h.driver.sentOf('getCommunityEvents')).toHaveLength(1)
    act(() => h.driver.emit({ kind: 'communityEvents', id: 'c1', page: 1, events: page(0, 20), total: 23 }))
    expect(h.session().communities.events).toMatchObject({ loading: false, total: 23 })
    expect(h.session().communities.events?.events).toHaveLength(20)
    act(() => h.session().communities.loadMoreEvents())
    expect(h.driver.last('getCommunityEvents')).toEqual({ kind: 'getCommunityEvents', id: 'c1', page: 2 })
    expect(h.session().communities.events?.loadingMore).toBe(true)
    act(() => h.driver.emit({ kind: 'communityEvents', id: 'c1', page: 2, events: page(20, 3), total: 23 }))
    expect(h.session().communities.events?.events.map((e) => e.id)).toEqual(page(0, 23).map((e) => e.id))
    act(() => h.session().communities.loadMoreEvents())
    expect(h.driver.sentOf('getCommunityEvents')).toHaveLength(2)
  })

  it('holds the events where the detail and the reminder find them, and shows a reminder set on one', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadEvents('c1'))
    act(() => h.driver.emit({ kind: 'communityEvents', id: 'c1', page: 1, events: page(0, 2), total: 2 }))
    expect(Object.keys(h.session().events.data.store.byId)).toEqual(['e0', 'e1'])
    act(() => h.session().events.data.setAttending(h.session().communities.events!.events[0], true))
    act(() => h.driver.emit({ kind: 'eventAttending', eventId: 'e0', attending: true }))
    expect(h.session().communities.events?.events[0].attending).toBe(true)
  })

  it("asks for the places of the events it holds, for the detail's place line", async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadEvents('c1'))
    act(() => h.driver.emit({ kind: 'communityEvents', id: 'c1', page: 1, events: [eventAt('e0', new Date(Date.now() + 1000), { place_id: 'p1' })], total: 1 }))
    expect(h.driver.last('getEventPlaces')?.placeIds).toEqual(['p1'])
  })

  it('drops an answer for a card that is no longer the open one, and the events of the card before', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadEvents('c1'))
    act(() => h.driver.emit({ kind: 'communityEvents', id: 'c1', page: 1, events: page(0, 2), total: 2 }))
    act(() => h.session().communities.loadEvents('c2'))
    expect(h.session().communities.events).toMatchObject({ id: 'c2', loading: true, events: [] })
    expect(h.session().events.data.store.byId).toEqual({})
    act(() => h.driver.emit({ kind: 'communityEvents', id: 'c1', page: 1, events: page(0, 2), total: 2 }))
    expect(h.session().communities.events).toMatchObject({ id: 'c2', loading: true, events: [] })
  })

  it('leaves the loading state when the read fails', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadEvents('c1'))
    act(() => h.driver.emit({ kind: 'communityEvents', id: 'c1', page: 1, events: [], total: 0, failed: true }))
    expect(h.session().communities.events).toMatchObject({ loading: false, failed: true, events: [] })
  })

  it('keeps the pages shown when a later page fails', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadEvents('c1'))
    act(() => h.driver.emit({ kind: 'communityEvents', id: 'c1', page: 1, events: page(0, 20), total: 23 }))
    act(() => h.session().communities.loadMoreEvents())
    act(() => h.driver.emit({ kind: 'communityEvents', id: 'c1', page: 2, events: [], total: 0, failed: true }))
    expect(h.session().communities.events).toMatchObject({ loadingMore: false, failed: false, total: 23 })
    expect(h.session().communities.events?.events).toHaveLength(20)
  })
})
