import { describe, it, expect, vi, afterEach } from 'vitest'
import { render, screen, act, fireEvent, cleanup, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { CommunitiesPage } from '../../features/communities/CommunitiesPage'
import { CommunityModal, SECTION_LOAD_ERROR, openCommunityModal } from '../../features/communities/CommunityModal'
import { openCommunityCreateModal, openCommunityEditModal, readCommunityPicture } from '../../features/communities/CommunityCreateModal'
import { SessionProvider } from '../../features/session/SessionContext'
import { PopupHost, ToastHost, closeTopPopup, resetPopups } from '../../design'
import type { Community, CommunityDetailMessage, CommunityMember, CommunityPlaceOption, CommunityPlaceOptionsMessage } from '@explorer-core/engine/protocol'
import type { CommunitiesState, CommunityMembers, CommunitySave, VoiceChatSession } from '../../features/session/useEngineSession'
import { fakeProfileState, fakeSession } from '../harness'
import type { CardAction } from '../../features/communities/MemberMenu'
import { setPlaceLike } from '@explorer-core/features/map/mapApi'
import { pending, sessionId } from '@explorer-core/lib/analytics'
import { dispatchCancelLayer } from '@explorer-core/lib/cancelLayers'

vi.mock('@explorer-core/features/map/mapApi', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@explorer-core/features/map/mapApi')>()),
  setPlaceLike: vi.fn()
}))

afterEach(resetPopups) // the community modal now lives on the module-level popup stack

// The empty states' icons, as drawn: two people for the communities, a lens for a search.
const PEOPLE_PATH = 'M8.5 11a3 3 0 1 0 0-6 3 3 0 0 0 0 6Zm7 0a3 3 0 1 0 0-6 3 3 0 0 0 0 6Zm-7 1.5C5.5 12.5 2 14 2 16.5V19h8v-2.5c0-1 .5-2 1.4-2.7a7 7 0 0 0-2.9-.8Zm7 0c-.6 0-1.2.1-1.8.2 1 .8 1.8 1.8 1.8 3.3V19h6v-2.5c0-2.5-3.5-4-6-4Z'
const iconPaths = (title: HTMLElement): (string | null)[] =>
  [...(title.closest('[data-variant="inline"]')?.querySelectorAll(':scope > [aria-hidden="true"] svg path') ?? [])].map((path) => path.getAttribute('d'))

const community = (over: Partial<Community>): Community => ({
  id: 'c1',
  name: 'Builders',
  description: 'we build',
  membersCount: 12,
  role: 'none',
  ownerName: 'Owner',
  privacy: 'public',
  ...over
})

describe('communities page clicks', () => {
  // The community detail modal opens as a popup and reads live data via useSession(), so the page and
  // <PopupHost/> must share one SessionProvider (its `communities` is what the popup content reads).
  // `mine` is My Communities; `items` the browse grid's pages.
  function renderPage(items: Community[], opts: { mine?: Community[]; browse?: Partial<CommunitiesState['browse']> } = {}): CommunitiesState {
    const session = fakeSession()
    session.communities = {
      ...session.communities,
      open: true,
      list: opts.mine ?? [],
      browse: { search: '', items, total: items.length, loading: false, loadingMore: false, ...opts.browse },
      join: vi.fn(),
      requestToJoin: vi.fn(),
      cancelRequest: vi.fn(),
      loadDetail: vi.fn(),
      loadBrowse: vi.fn(),
      loadMoreBrowse: vi.fn()
    }
    render(
      <SessionProvider value={session}>
        <CommunitiesPage communities={session.communities} profile={fakeProfileState()} onNavigate={vi.fn()} />
        <PopupHost />
      </SessionProvider>
    )
    return session.communities
  }

  it('opening the page reads the first page of every community', () => {
    const communities = renderPage([])
    expect(vi.mocked(communities.loadBrowse)).toHaveBeenCalledWith('')
  })

  it('Join on a public browse card joins that community', async () => {
    const communities = renderPage([community({ id: 'c1', role: 'none' })])
    expect(screen.getByText('Public')).toBeInTheDocument()
    expect(screen.getByText('12 Members')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: /^Join community:/ }))
    expect(vi.mocked(communities.join)).toHaveBeenCalledWith('c1')
  })

  it('a private card asks to join, and cancels a request in flight', async () => {
    const communities = renderPage([
      community({ id: 'p1', name: 'Locked', privacy: 'private' }),
      community({ id: 'p2', name: 'Asked', privacy: 'private', pendingRequestId: 'r2' })
    ])
    expect(screen.getAllByText('Private')).toHaveLength(2)
    expect(screen.getAllByText('12 Members')).toHaveLength(2)
    expect(screen.queryByRole('button', { name: /^Join community:/ })).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'Request to Join' }))
    expect(vi.mocked(communities.requestToJoin)).toHaveBeenCalledWith('p1')
    await userEvent.click(screen.getByRole('button', { name: 'Cancel join request' }))
    expect(vi.mocked(communities.cancelRequest)).toHaveBeenCalledWith('p2', 'r2')
    // neither click opened the card
    expect(vi.mocked(communities.loadDetail)).not.toHaveBeenCalled()
  })

  it("shows the user's friends in the community and its description", () => {
    const friends = [
      { address: '0xa', name: 'Mojito', hasClaimedName: true },
      { address: '0xb', name: 'Kimbo', hasClaimedName: false }
    ]
    renderPage([community({ id: 'c1', friends })])
    expect(screen.getByLabelText('Friends in this community: Mojito, Kimbo')).toBeInTheDocument()
    expect(screen.getByRole('tooltip', { name: 'Mojito' })).toBeInTheDocument()
    expect(screen.getByText('we build')).toBeInTheDocument()
  })

  it('View on a joined community opens its modal and loads detail', async () => {
    const first = pending().length
    const communities = renderPage([community({ id: 'c1', role: 'member' })])
    await userEvent.click(screen.getByRole('button', { name: 'View' }))
    expect(vi.mocked(communities.loadDetail)).toHaveBeenCalledWith('c1')
    expect(screen.getByRole('heading', { name: 'Builders', level: 2 })).toBeInTheDocument()
    expect(pending().slice(first).filter((event) => event.event === 'open_community_profile').map((event) => event.properties)).toEqual([
      { community_id: 'c1', session_id: sessionId() }
    ])
  })

  it('opens a community programmatically without counting a profile click', () => {
    const first = pending().length
    renderPage([community({ id: 'c1' })])
    act(() => { openCommunityModal('c1', () => undefined) })
    expect(screen.getByRole('heading', { name: 'Builders', level: 2 })).toBeInTheDocument()
    expect(pending().slice(first).filter((event) => event.event === 'open_community_profile')).toEqual([])
  })

  // My Communities is its own list (every membership, an unlisted one too), apart from the grid
  it('My Communities lists every membership, an unlisted one included', async () => {
    const hidden = community({ id: 'c-unlisted', name: 'Secret Club', role: 'owner', privacy: 'private', visibility: 'unlisted' })
    const communities = renderPage([community({ id: 'c1', role: 'none' })], { mine: [hidden] })
    expect(screen.queryByText("You haven't joined any communities yet.")).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: /Secret Club/ }))
    expect(vi.mocked(communities.loadDetail)).toHaveBeenCalledWith('c-unlisted')
    expect(screen.getByRole('heading', { name: 'Secret Club' })).toBeInTheDocument()
  })

  it('VIEW ALL shows the communities the user is a member of', async () => {
    renderPage([community({ id: 'c1', role: 'none' })], { mine: [community({ id: 'c-unlisted', name: 'Secret Club', role: 'owner' })] })
    expect(screen.getByText('Browse Communities')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: /VIEW ALL/ }))
    expect(screen.getByText('My Communities', { selector: 'span:not([class*="sideHead"])' })).toBeInTheDocument()
    expect(screen.getByText('(1)')).toBeInTheDocument()
  })

  it("titles the grid with the service's total", () => {
    renderPage([community({ id: 'c1' })], { browse: { total: 57 } })
    expect(screen.getByText('Browse Communities')).toBeInTheDocument()
    expect(screen.getByText('(57)')).toBeInTheDocument()
  })

  it('searches a second after typing stops, at once on Enter, and lists everything when cleared', () => {
    vi.useFakeTimers()
    try {
      const communities = renderPage([])
      const loadBrowse = vi.mocked(communities.loadBrowse)
      loadBrowse.mockClear()
      const field = screen.getByRole('textbox', { name: 'Search' })
      fireEvent.change(field, { target: { value: 'pi' } })
      fireEvent.change(field, { target: { value: 'pix' } })
      act(() => vi.advanceTimersByTime(999))
      expect(loadBrowse).not.toHaveBeenCalled()
      act(() => vi.advanceTimersByTime(1))
      expect(loadBrowse).toHaveBeenCalledTimes(1)
      expect(loadBrowse).toHaveBeenCalledWith('pix')
      fireEvent.change(field, { target: { value: 'pixel' } })
      fireEvent.keyDown(field, { key: 'Enter' })
      expect(loadBrowse).toHaveBeenLastCalledWith('pixel')
      // the delayed search for the same text was cancelled
      act(() => vi.advanceTimersByTime(2000))
      expect(loadBrowse).toHaveBeenCalledTimes(2)
      fireEvent.click(screen.getByRole('button', { name: 'Clear search' }))
      expect(loadBrowse).toHaveBeenLastCalledWith('')
    } finally {
      vi.useRealTimers()
    }
  })

  it('the same search again reads nothing', () => {
    const communities = renderPage([], { browse: { search: 'pix' } })
    const loadBrowse = vi.mocked(communities.loadBrowse)
    loadBrowse.mockClear()
    const field = screen.getByRole('textbox', { name: 'Search' })
    fireEvent.change(field, { target: { value: 'pix' } })
    fireEvent.keyDown(field, { key: 'Enter' })
    expect(loadBrowse).not.toHaveBeenCalled()
  })

  it("titles search results, says when nothing matches, and goes back to every community", async () => {
    const communities = renderPage([], { browse: { search: 'zzzz' } })
    expect(screen.getByText("Results for 'zzzz'")).toBeInTheDocument()
    expect(screen.getByText('(0)')).toBeInTheDocument()
    expect(screen.getByText('No Communities match your search terms.')).toBeInTheDocument()
    vi.mocked(communities.loadBrowse).mockClear()
    await userEvent.click(screen.getByRole('button', { name: 'Back to Browse Communities' }))
    expect(vi.mocked(communities.loadBrowse)).toHaveBeenCalledWith('')
  })

  it('says nothing matches a search with no results in the shared empty state', () => {
    renderPage([], { browse: { search: 'zzzz' } })
    const title = screen.getByText('No Communities match your search terms.')
    expect(title.closest('[data-variant="inline"]')).not.toBeNull()
    // the search glyph: a lens and its handle
    expect(iconPaths(title)).toEqual(['M21 21l-4.3-4.3'])
    expect(title.closest('[data-variant="inline"]')?.querySelector('svg circle')).not.toBeNull()
    expect(screen.queryByText('No communities streaming')).toBeNull()
  })

  it('says no community is streaming when the Streaming filter hides every community', async () => {
    renderPage([community({ id: 'c1', name: 'Builders' })])
    await userEvent.click(screen.getByRole('button', { name: 'Streaming' }))
    const title = screen.getByText('No communities streaming')
    expect(title.closest('[data-variant="inline"]')).not.toBeNull()
    expect(iconPaths(title)).toEqual([PEOPLE_PATH])
    expect(screen.queryByText('No Communities match your search terms.')).toBeNull()
  })

  it('says no community is streaming when a search finds communities but none is live', async () => {
    renderPage([community({ id: 'c1', name: 'Builders' })], { browse: { search: 'Build' } })
    await userEvent.click(screen.getByRole('button', { name: 'Streaming' }))
    expect(screen.getByText('No communities streaming')).toBeInTheDocument()
    expect(screen.queryByText('No Communities match your search terms.')).toBeNull()
  })

  it('says none of My Communities is streaming when the Streaming filter hides them all', async () => {
    renderPage([], { mine: [community({ id: 'm1', name: 'Mine', role: 'member' })] })
    await userEvent.click(screen.getByRole('button', { name: 'VIEW ALL ›' }))
    await userEvent.click(screen.getByRole('button', { name: 'Streaming' }))
    expect(screen.getByText('No communities streaming')).toBeInTheDocument()
    expect(screen.queryByText('You haven’t joined any communities yet.')).toBeNull()
  })

  it('keeps showing a live community when the Streaming filter is on', async () => {
    renderPage([community({ id: 'c1', name: 'Builders', voiceChatStatus: { isActive: true, participantCount: 3, moderatorCount: 1 } })])
    await userEvent.click(screen.getByRole('button', { name: 'Streaming' }))
    expect(screen.getByText('Builders')).toBeInTheDocument()
    expect(screen.queryByText('No communities streaming')).toBeNull()
  })

  it('a failed first page shows no count and no empty state (the toast says it failed)', () => {
    renderPage([], { browse: { failed: true, total: 0 } })
    expect(screen.getByText('Browse Communities')).toBeInTheDocument()
    expect(screen.queryByText('(0)')).toBeNull()
    expect(screen.queryByText('No Communities match your search terms.')).toBeNull()
  })

  it('shows a spinner and no count while the first page is read', () => {
    renderPage([], { browse: { loading: true, total: 0 } })
    expect(screen.queryByText('(0)')).toBeNull()
    expect(screen.queryByText('No Communities match your search terms.')).toBeNull()
  })

  it("reads the next page when the grid's end comes into view, while there is one", () => {
    const observed: Array<(entries: Array<{ isIntersecting: boolean }>) => void> = []
    class FakeObserver {
      constructor(cb: (entries: Array<{ isIntersecting: boolean }>) => void) {
        observed.push(cb)
      }
      observe(): void {}
      disconnect(): void {}
    }
    vi.stubGlobal('IntersectionObserver', FakeObserver)
    try {
      const communities = renderPage([community({ id: 'c1' })], { browse: { total: 30 } })
      act(() => observed.at(-1)?.([{ isIntersecting: true }]))
      expect(vi.mocked(communities.loadMoreBrowse)).toHaveBeenCalledTimes(1)
      cleanup()
      observed.length = 0
      renderPage([community({ id: 'c1' })], { browse: { total: 1 } })
      expect(observed).toHaveLength(0)
    } finally {
      vi.unstubAllGlobals()
    }
  })
})

// My Communities' rows (role, join requests received, stream) and the panel shown with none.
describe('My Communities', () => {
  const idle = fakeSession().voiceChat.state!
  function renderMine(mine: Community[], over: Partial<CommunitiesState> = {}, voice: Partial<VoiceChatSession> = {}): void {
    const session = fakeSession()
    session.voiceChat = { ...session.voiceChat, ...voice }
    session.communities = { ...session.communities, open: true, list: mine, loadBrowse: vi.fn(), ...over }
    render(
      <SessionProvider value={session}>
        <CommunitiesPage communities={session.communities} profile={fakeProfileState()} voiceChat={session.voiceChat} onNavigate={vi.fn()} />
        <PopupHost />
      </SessionProvider>
    )
  }
  const row = (name: string): HTMLElement => screen.getByRole('button', { name })

  it('shows an owner and a moderator their role and the join requests received; a member neither', () => {
    renderMine(
      [
        community({ id: 'o', name: 'Owned', role: 'owner', privacy: 'private' }),
        community({ id: 'm', name: 'Moderated', role: 'moderator', privacy: 'private' }),
        community({ id: 'p', name: 'Plain', role: 'member', privacy: 'private' })
      ],
      // a member's community never shows a count, even one the data holds
      { requestsReceived: { o: 3, m: 1, p: 4 } }
    )
    expect(row('Owned')).toHaveTextContent(/OwnedOwner3 Requests Received$/)
    expect(row('Owned')).toHaveAccessibleDescription('Owner3 Requests Received')
    expect(row('Moderated')).toHaveTextContent(/ModeratedModerator1 Request Received$/)
    expect(row('Plain')).toHaveTextContent(/Plain$/)
    expect(row('Plain')).not.toHaveAttribute('aria-describedby')
  })

  it('shows no requests line while a managed community has none', () => {
    renderMine([community({ id: 'o', name: 'Owned', role: 'owner', privacy: 'private' }), community({ id: 'm', name: 'Moderated', role: 'moderator' })], { requestsReceived: { o: 0 } })
    expect(row('Owned')).toHaveTextContent(/OwnedOwner$/)
    expect(row('Moderated')).toHaveTextContent(/ModeratedModerator$/)
    expect(screen.queryByText(/Requests? Received/)).toBeNull()
  })

  it('marks a live community with its listeners, and the one the user listens to with the listening mark', () => {
    renderMine(
      [
        community({ id: 'a', name: 'OnAir', role: 'member', voiceChatStatus: { isActive: true, participantCount: 3, moderatorCount: 1 } }),
        community({ id: 'b', name: 'Listening', role: 'member' }),
        community({ id: 'c', name: 'Quiet', role: 'member' })
      ],
      {},
      {
        activeLoaded: true,
        active: [
          { communityId: 'a', communityName: 'OnAir', isMember: true, positions: [], worlds: [], participantCount: 20, moderatorCount: 1 },
          { communityId: 'b', communityName: 'Listening', isMember: true, positions: [], worlds: [], participantCount: 5, moderatorCount: 1 }
        ],
        state: { ...idle, status: 'inCall', kind: 'community', communityId: 'b', connection: 'connected' }
      }
    )
    // the live list's count wins over the community's own snapshot
    expect(within(row('OnAir')).getByRole('img', { name: 'Live stream, 20 listening' })).toHaveTextContent('20')
    expect(within(row('Listening')).getByRole('img', { name: 'Listening to this stream' })).toBeInTheDocument()
    // a screen reader hears the stream with the row
    expect(row('OnAir')).toHaveAccessibleDescription('Live stream, 20 listening')
    expect(row('Listening')).toHaveAccessibleDescription('Listening to this stream')
    expect(row('Quiet')).not.toHaveAttribute('aria-describedby')
    expect(within(row('Listening')).queryByRole('img', { name: /Live stream/ })).toBeNull()
    expect(within(row('Quiet')).queryByRole('img')).toBeNull()
  })

  it('with none, shows the Discover Communities panel in place of the section, with no button', () => {
    renderMine([])
    expect(screen.getByText('✨ Discover Communities')).toBeInTheDocument()
    expect(screen.getByText('Find your people and hang out!')).toBeInTheDocument()
    const panel = screen.getByText('Find your people and hang out!').parentElement!
    expect(within(panel).getAllByRole('listitem').map((li) => li.textContent)).toEqual([
      '🎯 Connect over shared interests',
      '🔔 Get notified about community events',
      '💬 Chat in a shared channel'
    ])
    expect(panel.querySelector('img')).toHaveAttribute('src', expect.stringContaining('discover-communities'))
    expect(within(panel).queryByRole('button')).toBeNull()
    // the section's title and VIEW ALL go with it
    expect(screen.queryByText('My Communities')).toBeNull()
    expect(screen.queryByRole('button', { name: /VIEW ALL/ })).toBeNull()
  })

  it('shows no panel before the list is read', () => {
    renderMine([], { loaded: false })
    expect(screen.queryByText('✨ Discover Communities')).toBeNull()
    expect(screen.getByText('My Communities')).toBeInTheDocument()
  })
})

describe('community modal clicks', () => {
  const detail = (over: Partial<CommunityDetailMessage> = {}): CommunityDetailMessage => ({
    kind: 'communityDetail',
    id: 'c1',
    places: [],
    ...over
  })

  type CardProps = Partial<React.ComponentProps<typeof CommunityModal>>
  /** `over`: more of the card's props, or the detail alone (null while it loads). */
  function renderModal(c: Community, over: CardProps | CommunityDetailMessage | null = {}) {
    const spies = { onJoin: vi.fn(), onRequestToJoin: vi.fn(), onCancelRequest: vi.fn(), onLeave: vi.fn(), onOpenChat: vi.fn(), onClose: vi.fn() }
    const props: CardProps = over == null || 'kind' in over ? { detail: over } : over
    const card = (more: CardProps): React.JSX.Element => (
      <>
        <PopupHost />
        <CommunityModal community={c} detail={detail()} {...spies} {...props} {...more} />
      </>
    )
    const { rerender } = render(card({}))
    return { ...spies, rerender: (more: CardProps) => rerender(card(more)) }
  }

  it('Join (non-member) joins', async () => {
    const s = renderModal(community({ role: 'none', privacy: 'public' }))
    await userEvent.click(screen.getByRole('button', { name: 'Join' }))
    expect(s.onJoin).toHaveBeenCalledWith('c1')
  })

  // A member leaves from the Joined button, asked first, and the card stays.
  it('member: open chat, and Joined leaves once the question is answered YES', async () => {
    const s = renderModal(community({ role: 'member' }))
    await userEvent.click(screen.getByRole('button', { name: 'Open chat' }))
    expect(s.onOpenChat).toHaveBeenCalledTimes(1)
    await userEvent.click(screen.getByRole('button', { name: 'Joined, Leave' }))
    expect(await screen.findByText("Are you sure you want to leave 'Builders'?")).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'NO' }))
    expect(s.onLeave).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('button', { name: 'Joined, Leave' }))
    await userEvent.click(await screen.findByRole('button', { name: 'YES' }))
    expect(s.onLeave).toHaveBeenCalledWith('c1')
    expect(s.onClose).not.toHaveBeenCalled()
  })

  // The menu: Notifications for every member, Copy Link for everyone, Leave Community
  // for a moderator only, Delete Community for the owner only.
  it.each([
    ['none', ['Copy Link']],
    ['member', ['Notifications', 'Copy Link']],
    ['moderator', ['Notifications', 'Copy Link', 'Leave Community']],
    ['owner', ['Notifications', 'Copy Link', 'Delete Community']]
  ] as const)('the menu of a community the user is %s in', async (role, items) => {
    renderModal(community({ role }), { onDelete: vi.fn(), onNotifications: vi.fn(), notifications: { subscribed: true, busy: false } })
    await userEvent.click(screen.getByRole('button', { name: 'More' }))
    const rows = [...screen.getByRole('menu', { name: 'More' }).querySelectorAll('[role^="menuitem"]')]
    expect(rows.map((row) => row.getAttribute('aria-label') ?? row.textContent)).toEqual(items)
    expect(rows[0].getAttribute('role')).toBe(items[0] === 'Notifications' ? 'menuitemcheckbox' : 'menuitem')
  })

  it('Joined carries both of its labels, the one at rest and the one for a press', () => {
    renderModal(community({ role: 'member' }))
    expect(screen.getByRole('button', { name: 'Joined, Leave' })).toHaveTextContent(/Joined\s*Leave/)
  })

  it('a community with no picture shows the default one', () => {
    const { container } = render(<CommunityModal community={community({ thumbnail: '' })} detail={null} onJoin={vi.fn()} onRequestToJoin={vi.fn()} onCancelRequest={vi.fn()} onLeave={vi.fn()} onOpenChat={vi.fn()} onClose={vi.fn()} />)
    expect(container.querySelector('header img')?.getAttribute('src')).toMatch(/thumbnail-default/)
  })

  it('owners and moderators have no Joined button', () => {
    for (const role of ['owner', 'moderator']) {
      renderModal(community({ role }))
      expect(screen.queryByRole('button', { name: 'Joined, Leave' })).toBeNull()
      cleanup()
    }
  })

  it('a moderator leaves from the menu, asked first', async () => {
    const s = renderModal(community({ role: 'moderator' }))
    await userEvent.click(screen.getByRole('button', { name: 'More' }))
    await userEvent.click(screen.getByRole('menuitem', { name: 'Leave Community' }))
    await userEvent.click(await screen.findByRole('button', { name: 'YES' }))
    expect(s.onLeave).toHaveBeenCalledWith('c1')
    expect(s.onClose).not.toHaveBeenCalled()
  })

  it('the Notifications toggle shows what was read, switches, and is held until read and while a switch runs', async () => {
    const onNotifications = vi.fn()
    const s = renderModal(community({ role: 'member' }), { onNotifications, notifications: { subscribed: null, busy: false } })
    await userEvent.click(screen.getByRole('button', { name: 'More' }))
    const toggle = (): HTMLElement => screen.getByRole('menuitemcheckbox', { name: 'Notifications' })
    expect(toggle()).toHaveAttribute('aria-disabled', 'true')
    s.rerender({ notifications: { subscribed: false, busy: false } })
    expect(toggle()).not.toHaveAttribute('aria-disabled')
    expect(toggle()).toHaveAttribute('aria-checked', 'false')
    await userEvent.click(toggle())
    expect(onNotifications).toHaveBeenCalledWith(true)
    s.rerender({ notifications: { subscribed: true, busy: true } })
    expect(toggle()).toHaveAttribute('aria-disabled', 'true')
    // the switch failed: the value it had comes back
    s.rerender({ notifications: { subscribed: false, busy: false } })
    expect(toggle()).toHaveAttribute('aria-checked', 'false')
  })

  it('Copy Link copies the community page with its utm fields and says so', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText } })
    render(<ToastHost />)
    renderModal(community({ id: 'c 1' }))
    await userEvent.click(screen.getByRole('button', { name: 'More' }))
    await userEvent.click(screen.getByRole('menuitem', { name: 'Copy Link' }))
    expect(writeText).toHaveBeenCalledTimes(1)
    const url = new URL(writeText.mock.calls[0][0] as string)
    expect(url.pathname).toBe('/social/communities/c%201')
    expect(Object.fromEntries(url.searchParams)).toMatchObject({ utm_org: 'dcl', utm_medium: 'organic', utm_campaign: 'communities' })
    expect(url.searchParams.get('utm_source')).toMatch(/^bevy-/)
    expect(await screen.findByText('Link successfully copied!')).toBeInTheDocument()
    vi.unstubAllGlobals()
  })

  it('shows Unlisted for an unlisted community, and the members count opens the Members tab', async () => {
    renderModal(community({ visibility: 'unlisted' }))
    expect(screen.getByText('Unlisted')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: /Members$/ }))
    expect(screen.getByRole('tab', { name: 'MEMBERS' })).toHaveAttribute('aria-selected', 'true')
  })

  it('offers the chat only in the world', () => {
    renderModal(community({ role: 'member' }), { inWorld: false })
    expect(screen.queryByRole('button', { name: 'Open chat' })).toBeNull()
  })

  it('rejecting an invite, once confirmed, closes the card', async () => {
    const onRejectInvite = vi.fn()
    const s = renderModal(community({ role: 'none', pendingInviteId: 'i1' }), { onRejectInvite })
    const answers = screen.getAllByRole('button', { name: /INVITE$/ }).map((b) => b.textContent?.trim())
    expect(answers).toEqual(['REJECT INVITE', 'ACCEPT INVITE'])
    await userEvent.click(screen.getByRole('button', { name: 'REJECT INVITE' }))
    await userEvent.click(await screen.findByRole('button', { name: 'YES' }))
    expect(onRejectInvite).toHaveBeenCalledWith('c1', 'i1')
    expect(s.onClose).toHaveBeenCalledTimes(1)
  })

  // The Voice Stream block, above the events.
  describe('voice stream', () => {
    const streamOf = (over: Partial<NonNullable<React.ComponentProps<typeof CommunityModal>['stream']>>) => ({
      live: false, inStream: false, canStart: false, pending: false, participants: 0,
      onStart: vi.fn(), onJoin: vi.fn(), onListening: vi.fn(), onLeave: vi.fn(), ...over
    })
    it('offers START COMMUNITY VOICE STREAM to those who may start one, and nothing to the others', async () => {
      const stream = streamOf({ canStart: true })
      const s = renderModal(community({ role: 'owner' }), { stream })
      await userEvent.click(within(screen.getByRole('region', { name: 'Voice Stream' })).getByRole('button', { name: 'Start stream' }))
      expect(stream.onStart).toHaveBeenCalledTimes(1)
      s.rerender({ stream: streamOf({}) })
      expect(screen.queryByRole('region', { name: 'Voice Stream' })).toBeNull()
    })
    it('shows who listens to a live stream with JOIN STREAM, and LISTENING once in it', async () => {
      const stream = streamOf({ live: true, participants: 7 })
      const s = renderModal(community({ role: 'member' }), { stream })
      const block = screen.getByRole('region', { name: 'Voice Stream' })
      expect(block).toHaveTextContent('7 Listening')
      await userEvent.click(within(block).getByRole('button', { name: 'Join stream' }))
      expect(stream.onJoin).toHaveBeenCalledTimes(1)
      const inIt = streamOf({ live: true, inStream: true, participants: 8 })
      s.rerender({ stream: inIt })
      await userEvent.click(screen.getByRole('button', { name: /LISTENING/ }))
      expect(inIt.onListening).toHaveBeenCalledTimes(1)
      await userEvent.click(screen.getByRole('button', { name: /Leave stream/ }))
      expect(inIt.onLeave).toHaveBeenCalledTimes(1)
    })
    it('is not shown outside the world, nor on a private community the user is not in', () => {
      const s = renderModal(community({ role: 'member' }), { stream: streamOf({ live: true }), inWorld: false })
      expect(screen.queryByRole('region', { name: 'Voice Stream' })).toBeNull()
      cleanup()
      renderModal(community({ role: 'none', privacy: 'private' }), { stream: streamOf({ live: true }) })
      expect(screen.queryByRole('region', { name: 'Voice Stream' })).toBeNull()
      void s
    })
  })

  it('close button closes the modal', async () => {
    const s = renderModal(community({}))
    await userEvent.click(screen.getByRole('button', { name: 'Close' }))
    expect(s.onClose).toHaveBeenCalledTimes(1)
  })

  describe('a private community the user is not in', () => {
    const locked = community({ id: 'p1', name: 'Locked', privacy: 'private', role: 'none' })

    it('shows the header and a notice in place of the tabs and the events', () => {
      renderModal(locked, null)
      expect(screen.getByRole('heading', { name: 'Locked', level: 2 })).toBeInTheDocument()
      expect(screen.getByRole('button', { name: 'Request to Join' })).toBeInTheDocument()
      expect(screen.getByText('This is a Private Community')).toBeInTheDocument()
      expect(screen.getByText('You must be a member of this Community to see its profile.')).toBeInTheDocument()
      expect(screen.queryByRole('tablist', { name: 'Community sections' })).toBeNull()
      expect(screen.getByText('Upcoming Events')).toBeInTheDocument()
      expect(screen.getByText("Only members can see this Community's events.")).toBeInTheDocument()
      expect(screen.queryByText('Loading…')).toBeNull()
    })

    it('keeps the request and the invite buttons', () => {
      renderModal({ ...locked, pendingRequestId: 'r1' }, null)
      expect(screen.getByRole('button', { name: 'Cancel join request' })).toBeInTheDocument()
      expect(screen.getByText('This is a Private Community')).toBeInTheDocument()
      cleanup()
      renderModal({ ...locked, pendingInviteId: 'i1' }, null)
      expect(screen.getByRole('button', { name: 'ACCEPT INVITE' })).toBeInTheDocument()
      expect(screen.getByRole('button', { name: 'REJECT INVITE' })).toBeInTheDocument()
      expect(screen.getByText('This is a Private Community')).toBeInTheDocument()
    })

    it('shows a member the tabs and the events', () => {
      renderModal({ ...locked, role: 'member' }, { events: { id: 'p1', events: [], total: 0, loading: false, loadingMore: false } })
      expect(screen.getByRole('tablist', { name: 'Community sections' })).toBeInTheDocument()
      expect(screen.queryByText('This is a Private Community')).toBeNull()
      expect(screen.getByText('No Upcoming Events')).toBeInTheDocument()
    })

    function openCard(c: Community, fetchFailed = false) {
      const session = fakeSession()
      const spies = { loadDetail: vi.fn(), loadMembers: vi.fn(), loadEvents: vi.fn(), loadPosts: vi.fn(), loadNotifications: vi.fn(), loadMemberSection: vi.fn(), fetch: vi.fn() }
      const view = (shown: Community): React.JSX.Element => {
        session.communities = {
          ...session.communities,
          browse: { ...session.communities.browse, items: [shown], total: 1 },
          error: fetchFailed ? { id: shown.id, action: 'fetch', message: 'There was an error loading the community. Please try again.' } : null,
          ...spies
        }
        return (
          <SessionProvider value={{ ...session }}>
            <PopupHost />
          </SessionProvider>
        )
      }
      const { rerender } = render(view(c))
      act(() => {
        openCommunityModal(c.id, () => undefined)
      })
      return { ...spies, show: (next: Community) => rerender(view(next)) }
    }

    it('asks for no detail, announcements, member list or notifications, and for all of them once the user is in', () => {
      const card = openCard(locked)
      expect(screen.getByText('This is a Private Community')).toBeInTheDocument()
      expect(card.fetch).toHaveBeenCalledWith('p1')
      expect(card.loadDetail).not.toHaveBeenCalled()
      expect(card.loadMembers).not.toHaveBeenCalled()
      expect(card.loadEvents).not.toHaveBeenCalled()
      expect(card.loadPosts).not.toHaveBeenCalled()
      expect(card.loadMemberSection).not.toHaveBeenCalled()
      expect(card.loadNotifications).not.toHaveBeenCalled()
      card.show({ ...locked, role: 'member' })
      expect(card.loadDetail).toHaveBeenCalledWith('p1')
      expect(card.loadMembers).toHaveBeenCalledWith('p1')
      expect(card.loadEvents).toHaveBeenCalledWith('p1')
      expect(card.loadPosts).toHaveBeenCalledWith('p1')
      expect(card.loadNotifications).toHaveBeenCalledWith('p1')
      expect(screen.getByRole('tablist', { name: 'Community sections' })).toBeInTheDocument()
    })

    it('does not call the refused read of the community an error', () => {
      openCard(locked, true)
      expect(screen.getByText('This is a Private Community')).toBeInTheDocument()
      expect(screen.queryByRole('alert')).toBeNull()
    })

    it('still says a failed read of a community the user may see', () => {
      openCard({ ...locked, privacy: 'public' }, true)
      expect(screen.getByRole('alert')).toHaveTextContent('There was an error loading the community. Please try again.')
    })
  })

  describe('a list that could not be read', () => {
    const member = community({ id: 'c1', role: 'member' })

    it('offers to read the places again in the PLACES and PHOTOS tabs, in place of their empty states', async () => {
      const onReloadDetail = vi.fn()
      renderModal(member, { detail: detail({ failed: true }), onReloadDetail })
      for (const tab of ['PLACES', 'PHOTOS']) {
        await userEvent.click(screen.getByRole('tab', { name: tab }))
        expect(screen.getByText(SECTION_LOAD_ERROR)).toBeInTheDocument()
        expect(screen.queryByText(/No Places|No photos/)).toBeNull()
      }
      await userEvent.click(screen.getByRole('button', { name: 'RETRY' }))
      expect(onReloadDetail).toHaveBeenCalledTimes(1)
    })

    it('offers to read the events again in the events column', async () => {
      const onLoadEvents = vi.fn()
      renderModal(member, { events: { id: 'c1', events: [], total: 0, loading: false, loadingMore: false, failed: true }, onLoadEvents })
      expect(screen.queryByText('No Upcoming Events')).toBeNull()
      expect(screen.getByText(SECTION_LOAD_ERROR)).toBeInTheDocument()
      await userEvent.click(screen.getByRole('button', { name: 'RETRY' }))
      expect(onLoadEvents).toHaveBeenCalledTimes(1)
    })
  })
})

// The card's Places tab: owners and moderators get an ADD PLACE tile that opens
// the Edit Community form, and can delete, after a confirmation, the linked places they own.
describe('community card places', () => {
  const mine = { id: 'pl-mine', title: 'My Plaza', positions: '1,2', isMine: true }
  const theirs = { id: 'pl-theirs', title: 'Their Plaza', positions: '3,4', isMine: false }
  const withPlaces = (places: CommunityDetailMessage['places']): CommunityDetailMessage => ({
    kind: 'communityDetail',
    id: 'c1',
    places,
  })
  function renderCard(role: string, places: CommunityDetailMessage['places']) {
    const spies = { onJoin: vi.fn(), onRequestToJoin: vi.fn(), onCancelRequest: vi.fn(), onLeave: vi.fn(), onOpenChat: vi.fn(), onClose: vi.fn(), onEdit: vi.fn(), onRemovePlace: vi.fn() }
    render(
      <>
        <PopupHost />
        <CommunityModal community={community({ id: 'c1', name: 'Builders', role })} detail={withPlaces(places)} {...spies} />
      </>
    )
    return spies
  }
  const openPlaces = async (): Promise<void> => userEvent.click(screen.getByRole('tab', { name: 'PLACES' }))

  it('puts ADD PLACE first for owners and moderators, opening the Edit Community form', async () => {
    for (const role of ['owner', 'moderator']) {
      const s = renderCard(role, [theirs])
      await openPlaces()
      const tiles = screen.getAllByRole('button', { name: /ADD PLACE|Delete/ })
      expect(tiles[0]).toHaveTextContent('ADD PLACE')
      await userEvent.click(screen.getByRole('button', { name: /ADD PLACE/ }))
      expect(s.onEdit).toHaveBeenCalledTimes(1)
      cleanup()
    }
  })

  it('shows members no ADD PLACE and no delete', async () => {
    renderCard('member', [mine])
    await openPlaces()
    expect(screen.queryByRole('button', { name: /ADD PLACE/ })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Delete My Plaza' })).toBeNull()
  })

  it('shows an owner of a community without places only the ADD PLACE tile, and a member the empty text', async () => {
    renderCard('owner', [])
    await openPlaces()
    expect(screen.getByRole('button', { name: /ADD PLACE/ })).toBeInTheDocument()
    expect(screen.queryByText('No Places linked to this Community yet.')).toBeNull()
    cleanup()
    renderCard('member', [])
    await openPlaces()
    expect(screen.getByText('No Places linked to this Community yet.')).toBeInTheDocument()
  })

  it('offers delete only on the places the user owns', async () => {
    renderCard('owner', [mine, theirs])
    await openPlaces()
    expect(screen.getByRole('button', { name: 'Delete My Plaza' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Delete Their Plaza' })).toBeNull()
  })

  it('asks first, and deletes only on DELETE', async () => {
    const s = renderCard('moderator', [mine])
    await openPlaces()
    await userEvent.click(screen.getByRole('button', { name: 'Delete My Plaza' }))
    expect(screen.getByText("Are you sure you want to delete [My Plaza] from [Builders]'s Places?")).toBeInTheDocument()
    expect(screen.getByText("Photos and events associated with this Place won't appear on the Community's profile anymore.")).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'CANCEL' }))
    expect(s.onRemovePlace).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('button', { name: 'Delete My Plaza' }))
    await userEvent.click(screen.getByRole('button', { name: 'DELETE' }))
    expect(s.onRemovePlace).toHaveBeenCalledWith('c1', 'pl-mine')
  })

  it('holds the delete while it is on its way, so it cannot be sent twice', async () => {
    renderCard('owner', [mine])
    await openPlaces()
    await userEvent.click(screen.getByRole('button', { name: 'Delete My Plaza' }))
    await userEvent.click(screen.getByRole('button', { name: 'DELETE' }))
    expect(screen.getByRole('button', { name: 'Delete My Plaza' })).toBeDisabled()
  })
})

// A place the places service read shows Like, Dislike, Favorite,
// Set as Home, Share and JUMP IN (on hover; jsdom has no layout, so they are in the tree), JUMP IN
// travels and closes the card, and a press on the card opens Place Detail.
describe('community card place actions', () => {
  const detailOf = (over: Record<string, unknown> = {}) => ({ id: 'pl-1', title: 'Plaza', description: '', image: '', positions: ['3,4'], base_position: '3,4', owner: null, user_like: true, ...over })
  function renderCard(place: CommunityDetailMessage['places'][number], role = 'member', session = fakeSession()) {
    const onClose = vi.fn()
    const onRemovePlace = vi.fn()
    render(
      <SessionProvider value={session}>
        <PopupHost />
        <CommunityModal
          community={community({ id: 'c1', name: 'Builders', role })}
          detail={{ kind: 'communityDetail', id: 'c1', places: [place] }}
          onJoin={vi.fn()}
          onRequestToJoin={vi.fn()}
          onCancelRequest={vi.fn()}
          onLeave={vi.fn()}
          onOpenChat={vi.fn()}
          onClose={onClose}
          onEdit={vi.fn()}
          onRemovePlace={onRemovePlace}
        />
      </SessionProvider>
    )
    return { session, onClose, onRemovePlace }
  }
  const openPlaces = async (): Promise<void> => userEvent.click(screen.getByRole('tab', { name: 'PLACES' }))

  it("shows the place's actions with the user's own vote, and JUMP IN travels and closes the card", async () => {
    const { session, onClose } = renderCard({ id: 'pl-1', title: 'Plaza', positions: '3,4', detail: detailOf() })
    await openPlaces()
    expect(screen.getByRole('button', { name: 'Like' })).toHaveAttribute('aria-pressed', 'true')
    for (const name of ['Dislike', 'Favorite', 'Set as Home', 'Share']) expect(screen.getByRole('button', { name })).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Jump in to Plaza' }))
    expect(session.map.teleportToPlace).toHaveBeenCalledWith(3, 4)
    expect(onClose).toHaveBeenCalled()
  })

  it('closes the Communities page behind the card when a jump goes ahead, and keeps it when refused', async () => {
    const session = fakeSession()
    session.communities = { ...session.communities, open: true, toggle: vi.fn() }
    vi.mocked(session.map.teleportToPlace).mockReturnValueOnce('refused').mockReturnValueOnce('sent')
    const { onClose } = renderCard({ id: 'pl-1', title: 'Plaza', positions: '3,4', detail: detailOf() }, 'member', session)
    await openPlaces()
    await userEvent.click(screen.getByRole('button', { name: 'Jump in to Plaza' }))
    expect(session.communities.toggle).not.toHaveBeenCalled()
    expect(onClose).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('button', { name: 'Jump in to Plaza' }))
    expect(session.communities.toggle).toHaveBeenCalledTimes(1)
    expect(onClose).toHaveBeenCalled()
  })

  it('jumps to a World by its realm', async () => {
    const { session } = renderCard({ id: 'w-1', title: 'Mansion', positions: 'me.dcl.eth', detail: detailOf({ id: 'w-1', title: 'Mansion', world: true, world_name: 'me.dcl.eth' }) })
    await openPlaces()
    await userEvent.click(await screen.findByRole('button', { name: 'Jump in to Mansion' }))
    expect(session.map.changeRealm).toHaveBeenCalledWith('me.dcl.eth')
  })

  it('opens Place Detail from the card', async () => {
    renderCard({ id: 'pl-1', title: 'Plaza', positions: '3,4', detail: detailOf() })
    await openPlaces()
    await userEvent.click(screen.getByRole('button', { name: 'Plaza' }))
    expect(screen.getByRole('dialog', { name: 'Plaza' })).toBeInTheDocument()
  })

  it("opens no Place Detail from the card's own buttons", async () => {
    vi.mocked(setPlaceLike).mockResolvedValue({ likes: 1, dislikes: 0, user_like: false, user_dislike: false })
    const { session } = renderCard({ id: 'pl-1', title: 'Plaza', positions: '3,4', isMine: true, detail: detailOf() }, 'owner')
    vi.mocked(session.map.teleportToPlace).mockReturnValue('refused')
    await openPlaces()
    const detailOpen = (): boolean => screen.queryByRole('dialog', { name: 'Plaza' }) != null
    await userEvent.click(screen.getByRole('button', { name: 'Like' }))
    expect(setPlaceLike).toHaveBeenCalledWith('pl-1', null)
    await userEvent.click(screen.getByRole('button', { name: 'Share' }))
    expect(screen.getByRole('menuitem', { name: 'Copy link' })).toBeInTheDocument()
    expect(detailOpen()).toBe(false)
    act(() => closeTopPopup())
    await userEvent.click(screen.getByRole('button', { name: 'Jump in to Plaza' }))
    expect(session.map.teleportToPlace).toHaveBeenCalledWith(3, 4)
    expect(detailOpen()).toBe(false)
    await userEvent.click(screen.getByRole('button', { name: 'Delete Plaza' }))
    expect(screen.getByRole('button', { name: 'DELETE' })).toBeInTheDocument()
    expect(detailOpen()).toBe(false)
  })

  it('offers ENTER PASSWORD for a World that asks one, and says Invited only on an invite-only one', async () => {
    const world = { id: 'w-1', title: 'Mansion', positions: 'me.dcl.eth', detail: detailOf({ id: 'w-1', title: 'Mansion', world: true, world_name: 'me.dcl.eth' }) }
    const session = fakeSession()
    vi.mocked(session.places.worldAccess).mockResolvedValue('password')
    renderCard(world, 'member', session)
    await openPlaces()
    expect(await screen.findByRole('button', { name: 'Enter password for Mansion' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Jump in to Mansion' })).toBeNull()
    cleanup()
    const closed = fakeSession()
    vi.mocked(closed.places.worldAccess).mockResolvedValue('denied')
    renderCard(world, 'member', closed)
    await openPlaces()
    expect(await screen.findByText('Invited only')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /Enter password|Jump in/ })).toBeNull()
  })

  it("shows on the card a vote changed in the Place Detail it opened, so it doesn't send it again", async () => {
    vi.mocked(setPlaceLike).mockResolvedValue({ likes: 1, dislikes: 0, user_like: true, user_dislike: false })
    renderCard({ id: 'pl-1', title: 'Plaza', positions: '3,4', detail: detailOf({ user_like: false }) })
    await openPlaces()
    expect(screen.getByRole('button', { name: 'Like' })).toHaveAttribute('aria-pressed', 'false')
    await userEvent.click(screen.getByRole('button', { name: 'Plaza' }))
    const detail = screen.getByRole('dialog', { name: 'Plaza' })
    await userEvent.click(within(detail).getByRole('button', { name: 'Like' }))
    expect(setPlaceLike).toHaveBeenLastCalledWith('pl-1', true)
    await userEvent.click(within(detail).getByRole('button', { name: 'Close place detail' }))
    const like = screen.getByRole('button', { name: 'Like' })
    await waitFor(() => expect(like).toHaveAttribute('aria-pressed', 'true'))
    await userEvent.click(like)
    expect(setPlaceLike).toHaveBeenLastCalledWith('pl-1', null)
  })

  it('moves the like rate to what the catalogue reads after a vote on the card', async () => {
    vi.mocked(setPlaceLike).mockResolvedValue({ likes: 3, dislikes: 1, user_like: true, user_dislike: false })
    const session = fakeSession()
    vi.mocked(session.places.readSigned).mockResolvedValue({ id: 'pl-1', like_rate: 0.6 })
    renderCard({ id: 'pl-1', title: 'Plaza', positions: '3,4', likeRate: 0.5, detail: detailOf({ user_like: false }) }, 'member', session)
    await openPlaces()
    expect(screen.getByText('50%')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Like' }))
    expect(await screen.findByText('60%')).toBeInTheDocument()
    expect(screen.queryByText('75%')).toBeNull()
  })

  it("asks a World's access once for a while, not on each return to PLACES", async () => {
    const session = fakeSession()
    vi.mocked(session.places.worldAccess).mockResolvedValue('password')
    renderCard({ id: 'w-1', title: 'Mansion', positions: 'me.dcl.eth', detail: detailOf({ id: 'w-1', title: 'Mansion', world: true, world_name: 'me.dcl.eth' }) }, 'member', session)
    await openPlaces()
    expect(await screen.findByRole('button', { name: 'Enter password for Mansion' })).toBeInTheDocument()
    await userEvent.click(screen.getByRole('tab', { name: 'MEMBERS' }))
    await openPlaces()
    expect(await screen.findByRole('button', { name: 'Enter password for Mansion' })).toBeInTheDocument()
    expect(session.places.worldAccess).toHaveBeenCalledTimes(1)
  })

  it("shows no actions for a place the places service didn't read", async () => {
    renderCard({ id: 'pl-1', title: 'Plaza', positions: '3,4' })
    await openPlaces()
    expect(screen.queryByRole('button', { name: 'Like' })).toBeNull()
    expect(screen.queryByRole('button', { name: /Jump in/ })).toBeNull()
  })
})

// The create form: it holds typed details (the scrim refuses, the deliberate
// closes ask), needs a name and a description, waits for the content check, and shows how it ended.
/** The form's places as the session holds them once read: none owned, none linked. */
const noPlaces = (over: Partial<CommunityPlaceOptionsMessage> = {}): CommunityPlaceOptionsMessage => ({
  kind: 'communityPlaceOptions',
  owned: [],
  linked: [],
  hiddenLinkedIds: [],
  linkedFailed: false,
  errors: [],
  ...over
})
const land: CommunityPlaceOption = { id: 'land-1', isWorld: false, label: 'Plaza (12,-34)', ownerName: 'Me' }
const world: CommunityPlaceOption = { id: 'world-1', isWorld: true, label: 'Mansion (me.dcl.eth)', ownerName: 'Me' }
const othersLand: CommunityPlaceOption = { id: 'land-9', isWorld: false, label: 'Their Plaza (1,1)', ownerName: 'Owner' }

describe('community create modal', () => {
  function renderCreate(initialPlaces: CommunityPlaceOptionsMessage | null = noPlaces()): {
    communities: CommunitiesState
    setSave: (save: CommunitySave | null) => void
    setPlaces: (places: CommunityPlaceOptionsMessage | null) => void
    onCreated: ReturnType<typeof vi.fn>
  } {
    const session = fakeSession()
    const onCreated = vi.fn()
    let places = initialPlaces
    let saved: CommunitySave | null = null
    const view = (save: CommunitySave | null): React.JSX.Element => {
      saved = save
      session.communities = { ...session.communities, save, placeOptions: places }
      return (
        <SessionProvider value={{ ...session }}>
          <PopupHost />
          <ToastHost />
        </SessionProvider>
      )
    }
    const { rerender } = render(view(null))
    act(() => {
      openCommunityCreateModal(true, onCreated)
    })
    return {
      communities: session.communities,
      setSave: (save) => rerender(view(save)),
      setPlaces: (next) => {
        places = next
        rerender(view(saved))
      },
      onCreated
    }
  }
  const fill = async (name = 'Builders', description = 'We build things'): Promise<void> => {
    await userEvent.type(screen.getByLabelText(/community name/i), name)
    await userEvent.type(screen.getByLabelText(/description/i), description)
  }

  it('ignores a backdrop click once something has been entered', async () => {
    renderCreate()
    await fill()
    fireEvent.click(document.querySelector('[class*="backdrop"]') as HTMLElement)
    expect(screen.queryByText('Discard this community?')).toBeNull()
    expect((screen.getByLabelText(/community name/i) as HTMLInputElement).value).toBe('Builders')
  })

  it('asks on CANCEL, and keeps the details when the answer is no', async () => {
    renderCreate()
    await fill()
    await userEvent.click(screen.getByRole('button', { name: 'CANCEL' }))
    await userEvent.click(screen.getByRole('button', { name: 'Keep editing' }))
    expect((screen.getByLabelText(/community name/i) as HTMLInputElement).value).toBe('Builders')
  })

  it('needs a description as well as a name, as the service does', async () => {
    renderCreate()
    await userEvent.type(screen.getByLabelText(/community name/i), 'Builders')
    expect(screen.getByRole('button', { name: 'CREATE' })).toBeDisabled()
    await userEvent.type(screen.getByLabelText(/description/i), '   ')
    expect(screen.getByRole('button', { name: 'CREATE' })).toBeDisabled()
    await userEvent.type(screen.getByLabelText(/description/i), 'We build things')
    expect(screen.getByRole('button', { name: 'CREATE' })).toBeEnabled()
  })

  it('sends membership and discoverability picked from our own listboxes', async () => {
    const { communities } = renderCreate()
    await fill()

    // A native <select> would open a Chromium popup, which the offscreen HUD cannot composite.
    expect(document.querySelector('select')).toBeNull()
    await userEvent.click(screen.getByRole('combobox', { name: /membership/i }))
    await userEvent.click(screen.getByRole('option', { name: /^Private\s*Membership by request\/invite/ }))
    await userEvent.click(screen.getByRole('combobox', { name: /discoverability/i }))
    await userEvent.click(screen.getByRole('option', { name: 'Unlisted' }))

    await userEvent.click(screen.getByRole('button', { name: 'CREATE' }))
    expect(communities.create).toHaveBeenCalledWith({
      name: 'Builders',
      description: 'We build things',
      privacy: 'private',
      discoverable: false,
      placeIds: []
    })
  })

  it('does not focus the name on open, and shows no error before anything is written', () => {
    renderCreate()
    expect(screen.getByLabelText(/community name/i)).not.toHaveFocus()
    expect(screen.getByLabelText(/community name/i)).not.toHaveAttribute('aria-invalid', 'true')
    expect(screen.getByLabelText(/description/i)).not.toHaveAttribute('aria-invalid', 'true')
    expect(screen.queryByText('Character limit reached')).toBeNull()
  })

  it('counts the characters, and past a limit shows the error and blocks CREATE', async () => {
    renderCreate()
    await userEvent.type(screen.getByLabelText(/community name/i), 'Bui')
    expect(screen.getByText('3/30')).toBeInTheDocument()
    expect(screen.getByText('0/500')).toBeInTheDocument()
    expect(screen.getByLabelText(/community name/i)).not.toHaveAttribute('maxLength')
    await userEvent.type(screen.getByLabelText(/description/i), 'We build things')
    expect(screen.getByRole('button', { name: 'CREATE' })).toBeEnabled()
    await userEvent.type(screen.getByLabelText(/community name/i), 'x'.repeat(28))
    expect(screen.getByText('31/30')).toBeInTheDocument()
    expect(screen.getByText('Character limit reached')).toBeInTheDocument()
    expect(screen.getByLabelText(/community name/i)).toHaveAttribute('aria-invalid', 'true')
    expect(screen.getByRole('button', { name: 'CREATE' })).toBeDisabled()
  })

  it('counts the text that is sent: a 30-character name with a trailing space is not past the limit', async () => {
    const { communities } = renderCreate()
    await fill(`${'x'.repeat(30)} `)
    expect(screen.getByText('30/30')).toBeInTheDocument()
    expect(screen.queryByText('Character limit reached')).toBeNull()
    expect(screen.getByLabelText(/community name/i)).not.toHaveAttribute('aria-invalid', 'true')
    await userEvent.click(screen.getByRole('button', { name: 'CREATE' }))
    expect(communities.create).toHaveBeenCalledWith(expect.objectContaining({ name: 'x'.repeat(30) }))
  })

  it('blocks CREATE on a description past 500 characters', async () => {
    renderCreate()
    await userEvent.type(screen.getByLabelText(/community name/i), 'Builders')
    fireEvent.change(screen.getByLabelText(/description/i), { target: { value: 'x'.repeat(501) } })
    expect(screen.getByText('501/500')).toBeInTheDocument()
    expect(screen.getByText('Character limit reached')).toBeInTheDocument()
    expect(screen.getByLabelText(/description/i)).toHaveAttribute('aria-invalid', 'true')
    expect(screen.getByRole('button', { name: 'CREATE' })).toBeDisabled()
  })

  it('reads a picture dropped on the uploader, and keeps a drop elsewhere on the form from the browser', async () => {
    renderCreate()
    const gif = new File(['GIF89a'], 'pic.gif', { type: 'image/gif' })
    const uploader = screen.getByLabelText('Profile picture').closest('[data-state]') as HTMLElement
    fireEvent.drop(uploader, { dataTransfer: { files: [gif] } })
    // the dropped file reached the picture's checks, which refuse a GIF
    expect(await screen.findByText('Invalid image file selected. Please check file type and size.')).toBeInTheDocument()
    const title = screen.getByRole('heading', { name: 'Create a Community' })
    expect(fireEvent.dragOver(title, { dataTransfer: { files: [gif] } })).toBe(false)
    expect(fireEvent.drop(title, { dataTransfer: { files: [gif] } })).toBe(false)
  })

  it("closes an open list on the engine's Cancel, and leaves the form open", async () => {
    renderCreate()
    const membership = screen.getByRole('combobox', { name: /membership/i })
    await userEvent.click(membership)
    expect(membership).toHaveAttribute('aria-expanded', 'true')
    await waitFor(() => expect(dispatchCancelLayer()).toBe(true))
    expect(membership).toHaveAttribute('aria-expanded', 'false')
    expect(screen.getByRole('dialog', { name: 'Create a Community' })).toBeInTheDocument()
    expect(dispatchCancelLayer()).toBe(false)
  })

  it('links the Content Policy and the Code of Ethics under the form', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    renderCreate()
    await userEvent.click(screen.getByRole('button', { name: 'Content Policy' }))
    await userEvent.click(screen.getByRole('button', { name: 'Code of Ethics.' }))
    expect(new URL(String(open.mock.calls[0]![0])).pathname).toBe('/content')
    expect(new URL(String(open.mock.calls[1]![0])).pathname).toBe('/ethics')
    open.mockRestore()
  })

  it('waits for the content check, then opens the new community without asking', async () => {
    const { setSave, onCreated } = renderCreate()
    await fill()
    await userEvent.click(screen.getByRole('button', { name: 'CREATE' }))
    act(() => setSave({ status: 'saving' }))
    expect(screen.getByText('Running Content Policy check. This may take a moment.')).toBeInTheDocument()
    // the check's progress stands in for the actions, and the fields take no input
    expect(screen.queryByRole('button', { name: 'CREATE' })).toBeNull()
    expect(screen.getByLabelText(/community name/i).closest('[inert]')).not.toBeNull()

    act(() => setSave({ status: 'done', result: { kind: 'communitySaveResult', mode: 'create', id: 'c-new' } }))
    expect(onCreated).toHaveBeenCalledWith('c-new')
    expect(screen.queryByText('Discard this community?')).toBeNull()
    expect(screen.queryByRole('dialog', { name: 'Create a Community' })).toBeNull()
  })

  it('keeps the form and says so when the create fails', async () => {
    const { setSave, onCreated } = renderCreate()
    await fill()
    act(() => setSave({ status: 'done', result: { kind: 'communitySaveResult', mode: 'create', error: 'HTTP 500: boom' } }))
    expect(await screen.findByText('There was an error creating community. Please try again.')).toBeInTheDocument()
    expect(onCreated).not.toHaveBeenCalled()
    expect((screen.getByLabelText(/community name/i) as HTMLInputElement).value).toBe('Builders')
  })

  it("shows the content check's findings, and EDIT COMMUNITY goes back to the form", async () => {
    const { communities, setSave } = renderCreate()
    await fill()
    act(() =>
      setSave({
        status: 'done',
        result: { kind: 'communitySaveResult', mode: 'create', moderation: { issues: { name: ['Hate speech', 'Slur'], description: [], image: ['Violence'] }, unavailable: false } }
      })
    )
    expect(screen.getByRole('heading', { name: "Your Community Couldn't Be Created" })).toBeInTheDocument()
    expect(screen.getByText('COMMUNITY NAME: [Hate speech], [Slur]')).toBeInTheDocument()
    expect(screen.getByText('COMMUNITY IMAGE: [Violence]')).toBeInTheDocument()
    expect(screen.queryByText(/COMMUNITY DESCRIPTION/)).toBeNull()

    await userEvent.click(screen.getByRole('button', { name: 'EDIT COMMUNITY' }))
    expect(communities.clearSave).toHaveBeenCalled()
    act(() => setSave(null))
    expect((screen.getByLabelText(/community name/i) as HTMLInputElement).value).toBe('Builders')
  })

  it('offers RETRY when the content check could not run', async () => {
    const { communities, setSave } = renderCreate()
    await fill()
    act(() =>
      setSave({
        status: 'done',
        result: { kind: 'communitySaveResult', mode: 'create', moderation: { issues: { name: [], description: [], image: [] }, unavailable: true } }
      })
    )
    expect(screen.getByText('Content verification is temporarily unavailable. Please try again later.')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'RETRY' }))
    expect(communities.create).toHaveBeenCalledWith(expect.objectContaining({ name: 'Builders', description: 'We build things' }))
  })

  it('reads no places behind the NAME gate', () => {
    const session = fakeSession()
    render(
      <SessionProvider value={{ ...session }}>
        <PopupHost />
      </SessionProvider>
    )
    act(() => {
      openCommunityCreateModal(false, vi.fn())
    })
    expect(screen.getByRole('dialog', { name: 'Get a NAME' })).toBeInTheDocument()
    expect(session.communities.loadPlaceOptions).not.toHaveBeenCalled()
  })

  it("opens the Worlds guide from the NAME gate's World link, and closes on CANCEL", async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    render(
      <SessionProvider value={{ ...fakeSession() }}>
        <PopupHost />
      </SessionProvider>
    )
    act(() => {
      openCommunityCreateModal(false, vi.fn())
    })
    await userEvent.click(screen.getByRole('button', { name: 'World' }))
    const url = new URL(String(open.mock.calls[0]![0]))
    expect(url.pathname).toBe('/blog/about-decentraland/decentraland-worlds-your-own-virtual-space')
    expect(url.searchParams.get('utm_campaign')).toBe('communities')
    await userEvent.click(screen.getByRole('button', { name: 'CANCEL' }))
    expect(screen.queryByRole('dialog', { name: 'Get a NAME' })).toBeNull()
    open.mockRestore()
  })

  it('reads the places as it opens, and waits for them before it can be filled', () => {
    const { communities, setPlaces } = renderCreate(null)
    expect(communities.loadPlaceOptions).toHaveBeenCalledWith(undefined)
    expect(screen.getByRole('progressbar', { name: 'Loading' })).toBeInTheDocument()
    expect(screen.queryByLabelText(/community name/i)).toBeNull()
    expect(screen.getByRole('button', { name: 'CREATE' })).toBeDisabled()
    act(() => setPlaces(noPlaces({ owned: [land] })))
    expect(screen.getByLabelText(/community name/i)).toBeInTheDocument()
    expect(screen.getByRole('combobox', { name: /places/i })).toHaveTextContent('Select LAND or World')
  })

  it('shows a message for each places read that failed', async () => {
    renderCreate(noPlaces({ errors: ['There was an error getting places. Please try again.'] }))
    expect(await screen.findByText('There was an error getting places. Please try again.')).toBeInTheDocument()
  })

  it('links places from the picker, hides the ones linked, and sends lands before worlds', async () => {
    const { communities } = renderCreate(noPlaces({ owned: [world, land] }))
    await fill()
    await userEvent.click(screen.getByRole('combobox', { name: /places/i }))
    await userEvent.click(screen.getByRole('option', { name: world.label }))
    await userEvent.click(screen.getByRole('combobox', { name: /places/i }))
    expect(screen.queryByRole('option', { name: world.label })).toBeNull()
    await userEvent.click(screen.getByRole('option', { name: land.label }))
    const tags = screen.getByRole('list', { name: 'Linked places' })
    expect(tags).toHaveTextContent(world.label)
    expect(tags).toHaveTextContent('Me')

    // removing one offers it again
    await userEvent.click(screen.getByRole('button', { name: `Remove ${land.label}` }))
    await userEvent.click(screen.getByRole('combobox', { name: /places/i }))
    await userEvent.click(screen.getByRole('option', { name: land.label }))

    await userEvent.click(screen.getByRole('button', { name: 'CREATE' }))
    expect(communities.create).toHaveBeenCalledWith(expect.objectContaining({ placeIds: ['land-1', 'world-1'] }))
  })

  it('closes untouched, with nothing to lose', () => {
    renderCreate()
    act(() => closeTopPopup())
    expect(screen.queryByRole('button', { name: 'CANCEL' })).toBeNull()
  })
})

// Edit Community: owners and moderators open it from the card, it loads the
// community, only the owner changes name, membership and discoverability, and only changes are sent.
describe('community edit', () => {
  const owned = community({ id: 'c9', name: 'Builders', description: 'We build', role: 'owner', privacy: 'private', visibility: 'unlisted', thumbnail: 'https://cdn/c9.png' })
  function renderEdit(
    c: Community,
    places: CommunityPlaceOptionsMessage | null = noPlaces({ communityId: c.id })
  ): { communities: CommunitiesState; setSave: (save: CommunitySave | null) => void } {
    const session = fakeSession()
    const view = (save: CommunitySave | null): React.JSX.Element => {
      session.communities = { ...session.communities, save, placeOptions: places }
      return (
        <SessionProvider value={{ ...session }}>
          <PopupHost />
          <ToastHost />
        </SessionProvider>
      )
    }
    const { rerender } = render(view(null))
    act(() => {
      openCommunityEditModal(c)
    })
    return { communities: session.communities, setSave: (save) => rerender(view(save)) }
  }

  it('offers Edit Community on the card to owners and moderators only', () => {
    const spies = { onJoin: vi.fn(), onRequestToJoin: vi.fn(), onCancelRequest: vi.fn(), onLeave: vi.fn(), onOpenChat: vi.fn(), onClose: vi.fn() }
    const onEdit = vi.fn()
    const { rerender } = render(<CommunityModal community={community({ role: 'moderator' })} detail={null} onEdit={onEdit} {...spies} />)
    expect(screen.getByRole('button', { name: 'Edit Community' })).toBeInTheDocument()
    rerender(<CommunityModal community={community({ role: 'member' })} detail={null} onEdit={onEdit} {...spies} />)
    expect(screen.queryByRole('button', { name: 'Edit Community' })).toBeNull()
  })

  it('opens with the community as it is, titled Edit Community, with SAVE', () => {
    renderEdit(owned)
    expect(screen.getByRole('heading', { name: 'Edit Community' })).toBeInTheDocument()
    expect((screen.getByLabelText(/community name/i) as HTMLInputElement).value).toBe('Builders')
    expect((screen.getByLabelText(/description/i) as HTMLTextAreaElement).value).toBe('We build')
    expect(screen.getByRole('combobox', { name: /membership/i })).toHaveTextContent(/^Private/)
    expect(screen.getByRole('combobox', { name: /discoverability/i })).toHaveTextContent(/^Unlisted/)
    expect(screen.getByRole('button', { name: 'SAVE' })).toBeEnabled()
  })

  it('lets a moderator change the description but not the name, membership or discoverability', () => {
    renderEdit({ ...owned, role: 'moderator' })
    expect(screen.getByLabelText(/community name/i)).toBeDisabled()
    expect(screen.getByRole('combobox', { name: /membership/i })).toBeDisabled()
    expect(screen.getByRole('combobox', { name: /discoverability/i })).toBeDisabled()
    expect(screen.getByLabelText(/description/i)).toBeEnabled()
  })

  it("holds an owner's SAVE on a name past the limit", async () => {
    renderEdit(owned)
    fireEvent.change(screen.getByLabelText(/community name/i), { target: { value: 'x'.repeat(31) } })
    expect(screen.getByText('Character limit reached')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'SAVE' })).toBeDisabled()
  })

  it("does not hold a moderator's SAVE on a stored name past the limit they cannot change", () => {
    renderEdit({ ...owned, role: 'moderator', name: 'x'.repeat(31) })
    expect(screen.queryByText('Character limit reached')).toBeNull()
    expect(screen.getByRole('button', { name: 'SAVE' })).toBeEnabled()
  })

  it('sends only what changed', async () => {
    const { communities } = renderEdit(owned)
    await userEvent.clear(screen.getByLabelText(/description/i))
    await userEvent.type(screen.getByLabelText(/description/i), 'We build worlds')
    await userEvent.click(screen.getByRole('combobox', { name: /discoverability/i }))
    await userEvent.click(screen.getByRole('option', { name: /^Publicly Listed/ }))
    await userEvent.click(screen.getByRole('button', { name: 'SAVE' }))
    expect(communities.update).toHaveBeenCalledWith({ id: 'c9', description: 'We build worlds', discoverable: true })
  })

  it('closes without saving when nothing changed', async () => {
    const { communities } = renderEdit(owned)
    await userEvent.click(screen.getByRole('button', { name: 'SAVE' }))
    expect(communities.update).not.toHaveBeenCalled()
    expect(screen.queryByRole('dialog', { name: 'Edit Community' })).toBeNull()
    expect(screen.queryByText('Discard your changes?')).toBeNull()
  })

  it('reads the community\'s places as it opens, and shows the linked ones', () => {
    const { communities } = renderEdit(owned, noPlaces({ communityId: 'c9', owned: [land], linked: [othersLand] }))
    expect(communities.loadPlaceOptions).toHaveBeenCalledWith('c9')
    expect(screen.getByRole('list', { name: 'Linked places' })).toHaveTextContent(othersLand.label)
  })

  it('sends the whole new set of places when it changed, and leaves it out otherwise', async () => {
    const { communities } = renderEdit(owned, noPlaces({ communityId: 'c9', owned: [land, world], linked: [world] }))
    await userEvent.type(screen.getByLabelText(/description/i), '!')
    await userEvent.click(screen.getByRole('button', { name: 'SAVE' }))
    expect(communities.update).toHaveBeenLastCalledWith({ id: 'c9', description: 'We build!' })
  })

  it('unlinks a place and saves the rest', async () => {
    const { communities } = renderEdit(owned, noPlaces({ communityId: 'c9', owned: [land, world], linked: [world, land] }))
    await userEvent.click(screen.getByRole('button', { name: `Remove ${world.label}` }))
    await userEvent.click(screen.getByRole('button', { name: 'SAVE' }))
    expect(communities.update).toHaveBeenCalledWith({ id: 'c9', placeIds: ['land-1'] })
  })

  it('keeps the linked places it could not show when the places change', async () => {
    const { communities } = renderEdit(owned, noPlaces({ communityId: 'c9', owned: [land, world], linked: [world, land], hiddenLinkedIds: ['pl-disabled'] }))
    await userEvent.click(screen.getByRole('button', { name: `Remove ${world.label}` }))
    await userEvent.click(screen.getByRole('button', { name: 'SAVE' }))
    expect(communities.update).toHaveBeenCalledWith({ id: 'c9', placeIds: ['land-1', 'pl-disabled'] })
  })

  it('lets the owner unlink any place', () => {
    renderEdit(owned, noPlaces({ communityId: 'c9', owned: [land], linked: [land, othersLand] }))
    expect(screen.getByRole('button', { name: `Remove ${land.label}` })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: `Remove ${othersLand.label}` })).toBeInTheDocument()
  })

  it('lets a moderator unlink only the places they own', () => {
    renderEdit({ ...owned, role: 'moderator' }, noPlaces({ communityId: 'c9', owned: [land], linked: [land, othersLand] }))
    expect(screen.getByRole('button', { name: `Remove ${land.label}` })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: `Remove ${othersLand.label}` })).toBeNull()
    expect(screen.getByRole('list', { name: 'Linked places' })).toHaveTextContent(othersLand.label)
  })

  it('cannot change the places when the linked ones could not be read', async () => {
    const { communities } = renderEdit(owned, noPlaces({ communityId: 'c9', owned: [land], linkedFailed: true, errors: ['There was an error getting the community places. Please try again.'] }))
    expect(await screen.findByText('There was an error getting the community places. Please try again.')).toBeInTheDocument()
    expect(screen.getByRole('combobox', { name: /places/i })).toBeDisabled()
    await userEvent.type(screen.getByLabelText(/description/i), '!')
    await userEvent.click(screen.getByRole('button', { name: 'SAVE' }))
    expect(communities.update).toHaveBeenCalledWith({ id: 'c9', description: 'We build!' })
  })

  it('closes once saved, and keeps the form with a toast when the update fails', async () => {
    const { setSave } = renderEdit(owned)
    await userEvent.type(screen.getByLabelText(/description/i), '!')
    act(() => setSave({ status: 'done', result: { kind: 'communitySaveResult', mode: 'update', error: 'HTTP 500: boom' } }))
    expect(await screen.findByText('There was an error updating community. Please try again.')).toBeInTheDocument()
    expect(screen.getByRole('dialog', { name: 'Edit Community' })).toBeInTheDocument()
    act(() => setSave({ status: 'done', result: { kind: 'communitySaveResult', mode: 'update', id: 'c9' } }))
    expect(screen.queryByRole('dialog', { name: 'Edit Community' })).toBeNull()
  })
})

// Delete Community: the owner's ⋮ menu, asked first, and the card closes once
// the community is gone.
describe('community delete', () => {
  const spies = () => ({ onJoin: vi.fn(), onRequestToJoin: vi.fn(), onCancelRequest: vi.fn(), onLeave: vi.fn(), onOpenChat: vi.fn(), onClose: vi.fn() })

  it('is in the owner\'s menu only', async () => {
    const onDelete = vi.fn()
    const { rerender } = render(<CommunityModal community={community({ role: 'moderator' })} detail={null} onDelete={onDelete} {...spies()} />)
    await userEvent.click(screen.getByRole('button', { name: 'More' }))
    expect(screen.queryByRole('menuitem', { name: 'Delete Community' })).toBeNull()
    rerender(<CommunityModal community={community({ role: 'owner' })} detail={null} onDelete={onDelete} {...spies()} />)
    expect(screen.getByRole('menuitem', { name: 'Delete Community' })).toBeInTheDocument()
  })

  it('does not offer the owner Leave community', async () => {
    render(<CommunityModal community={community({ role: 'owner' })} detail={null} {...spies()} />)
    await userEvent.click(screen.getByRole('button', { name: 'More' }))
    expect(screen.queryByRole('menuitem', { name: 'Leave Community' })).toBeNull()
  })

  it('asks first, and deletes only on CONTINUE', async () => {
    const onDelete = vi.fn()
    render(
      <>
        <CommunityModal community={community({ id: 'c7', name: 'Builders', role: 'owner' })} detail={null} onDelete={onDelete} {...spies()} />
        <PopupHost />
      </>
    )
    await userEvent.click(screen.getByRole('button', { name: 'More' }))
    await userEvent.click(screen.getByRole('menuitem', { name: 'Delete Community' }))
    expect(screen.getByText('Are you sure you want to delete [Builders] Community?')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'CANCEL' }))
    expect(onDelete).not.toHaveBeenCalled()

    await userEvent.click(screen.getByRole('button', { name: 'More' }))
    await userEvent.click(screen.getByRole('menuitem', { name: 'Delete Community' }))
    await userEvent.click(screen.getByRole('button', { name: 'CONTINUE' }))
    expect(onDelete).toHaveBeenCalledWith('c7')
  })

  it('closes the card once the community is deleted', () => {
    const session = fakeSession()
    const owned = community({ id: 'c7', role: 'owner' })
    const view = (deleted: string | null): React.JSX.Element => {
      session.communities = { ...session.communities, list: [owned], deleted, loadDetail: vi.fn() }
      return (
        <SessionProvider value={{ ...session }}>
          <PopupHost />
        </SessionProvider>
      )
    }
    const { rerender } = render(view(null))
    const onClosed = vi.fn()
    act(() => {
      openCommunityModal('c7', onClosed)
    })
    expect(screen.getByRole('heading', { name: 'Builders', level: 2 })).toBeInTheDocument()
    rerender(view('c7'))
    expect(screen.queryByRole('heading', { name: 'Builders' })).toBeNull()
    expect(onClosed).toHaveBeenCalledTimes(1)
  })
})

// The checks on a picked picture, with their three messages.
describe('community picture checks', () => {
  const file = (bytes: number, type = 'image/png'): File => new File([new Uint8Array(bytes)], 'pic', { type })
  const stubImage = (w: number, h: number): void => {
    // jsdom has no object URLs: the check reads the dimensions from one
    URL.createObjectURL = vi.fn(() => 'blob:pic')
    URL.revokeObjectURL = vi.fn()
    vi.stubGlobal(
      'Image',
      class {
        onload: (() => void) | null = null
        naturalWidth = w
        naturalHeight = h
        set src(_: string) {
          setTimeout(() => this.onload?.())
        }
      }
    )
  }
  afterEach(() => vi.unstubAllGlobals())

  it('takes a PNG or JPEG within 500 KB and 512×512 px', async () => {
    stubImage(512, 512)
    expect(await readCommunityPicture(file(512000))).toEqual({ dataUrl: expect.stringMatching(/^data:image\/png;base64,/) })
    expect(await readCommunityPicture(file(1000, 'image/jpeg'))).toEqual({ dataUrl: expect.stringMatching(/^data:image\/jpeg;base64,/) })
  })

  it('refuses other types, and says which limit a picture breaks', async () => {
    stubImage(600, 400)
    expect(await readCommunityPicture(file(1000, 'image/gif'))).toEqual({ error: 'Invalid image file selected. Please check file type and size.' })
    expect(await readCommunityPicture(file(1000))).toEqual({ error: 'Selected image exceeds 512x512 px size limit.' })
    expect(await readCommunityPicture(file(512001))).toEqual({ error: 'Invalid image file selected. Please check file type and size.' })
    stubImage(100, 100)
    expect(await readCommunityPicture(file(512001))).toEqual({ error: 'Selected image exceeds 500KB size limit.' })
  })

  it('refuses a large picture without reading it as text, and frees its object URL', async () => {
    stubImage(4000, 3000)
    const read = vi.spyOn(FileReader.prototype, 'readAsDataURL')
    expect(await readCommunityPicture(file(5_000_000, 'image/jpeg'))).toEqual({ error: 'Invalid image file selected. Please check file type and size.' })
    expect(read).not.toHaveBeenCalled()
    expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:pic')
    read.mockRestore()
  })
})

// The card's Members tab: the row opens the passport, carries the
// friendship button for the relationship, and a menu with View Profile, Chat, the owner's and
// moderators' actions, Block and Report.
// The Members tab's look, as the community card draws it: the sections as pills, their empty states with their
// pictures, placeholder rows while a section loads, and a request's REJECT before ACCEPT.
describe('community card members look', () => {
  const owned = (): Community => community({ id: 'c8', name: 'Builders', role: 'owner', privacy: 'private' })
  function renderSections(sections: React.ComponentProps<typeof CommunityModal>['sections']) {
    const onLoadSection = vi.fn()
    render(
      <>
        <PopupHost />
        <CommunityModal community={owned()} detail={null} sections={sections} onLoadSection={onLoadSection} onJoin={vi.fn()} onRequestToJoin={vi.fn()} onCancelRequest={vi.fn()} onLeave={vi.fn()} onOpenChat={vi.fn()} onClose={vi.fn()} />
      </>
    )
    return onLoadSection
  }
  const read = (section: 'banned' | 'requests' | 'invites', members: Array<{ address: string; name: string; requestId: string }>) => ({
    kind: 'communityMemberSection' as const,
    id: 'c8',
    section,
    page: 1,
    members: members.map((m) => ({ ...m, role: 'none' })),
    total: members.length,
    loadingMore: false
  })

  it('draws the sections as the HUD pills, above the list', async () => {
    renderSections({})
    await userEvent.click(screen.getByRole('tab', { name: 'MEMBERS' }))
    const strip = screen.getByRole('tablist', { name: 'Member sections' })
    expect(within(strip).getAllByRole('tab').map((t) => t.textContent)).toEqual(['MEMBERS', 'JOIN REQUESTS', 'INVITED', 'BANNED'])
  })

  it('shows placeholder rows while a section loads, and its picture when it is empty', async () => {
    renderSections({})
    await userEvent.click(screen.getByRole('tab', { name: 'MEMBERS' }))
    await userEvent.click(screen.getByRole('tab', { name: 'BANNED' }))
    expect(screen.getAllByRole('status', { name: 'Loading' }).length).toBeGreaterThan(0)
    cleanup()
    renderSections({ banned: read('banned', []) })
    await userEvent.click(screen.getByRole('tab', { name: 'MEMBERS' }))
    await userEvent.click(screen.getByRole('tab', { name: 'BANNED' }))
    expect(screen.getByText('No Banned Accounts')).toBeInTheDocument()
    expect(screen.getByText("Banned accounts won't be able to find your Community.")).toBeInTheDocument()
    expect(document.querySelector('img[src*="banned-img"]')).not.toBeNull()
  })

  it("puts a request's REJECT before its ACCEPT", async () => {
    renderSections({ requests: read('requests', [{ address: '0xr', name: 'Asker', requestId: 'q1' }]) })
    await userEvent.click(screen.getByRole('tab', { name: 'MEMBERS' }))
    await userEvent.click(screen.getByRole('tab', { name: /JOIN REQUESTS/ }))
    expect(screen.getAllByRole('button', { name: /^(REJECT|ACCEPT)$/ }).map((b) => b.textContent)).toEqual(['REJECT', 'ACCEPT'])
  })
})

describe('community card members', () => {
  const owner = { address: '0xowner', name: 'Boss', role: 'owner', hasClaimedName: true }
  const mod = { address: '0xmod', name: 'Mod', role: 'moderator', hasClaimedName: true }
  const plain = { address: '0xabcd1234', name: 'Plain', role: 'member', hasClaimedName: false }
  const me = { address: '0xme', name: 'Me', role: 'member', hasClaimedName: true }
  const members = [owner, mod, plain, me]
  const noDetail: CommunityDetailMessage = { kind: 'communityDetail', id: 'c1', places: [] }
  const listOf = (rows: CommunityMember[], over: Partial<CommunityMembers> = {}): CommunityMembers => ({ id: 'c1', members: rows, total: rows.length, loading: false, loadingMore: false, ...over })
  const withMembers = listOf(members)

  function renderCard(role: string, over: Partial<React.ComponentProps<typeof CommunityModal>> = {}) {
    const spies = {
      onJoin: vi.fn(), onRequestToJoin: vi.fn(), onCancelRequest: vi.fn(), onLeave: vi.fn(), onOpenChat: vi.fn(), onClose: vi.fn(),
      onFriend: vi.fn(), onViewProfile: vi.fn(), onMemberMenu: vi.fn(), onMemberAction: vi.fn()
    }
    const card = (props: Partial<React.ComponentProps<typeof CommunityModal>>): React.JSX.Element => (
      <>
        <PopupHost />
        <CommunityModal community={community({ id: 'c1', name: 'Builders', role })} detail={noDetail} members={withMembers} me={{ address: '0xME', name: 'Me' }} {...spies} {...props} />
      </>
    )
    const { rerender } = render(card(over))
    return { ...spies, rerender: (props: Partial<React.ComponentProps<typeof CommunityModal>>) => rerender(card({ ...over, ...props })) }
  }
  const openMembers = async (): Promise<void> => userEvent.click(screen.getByRole('tab', { name: 'MEMBERS' }))
  /** The member menu's rows as the card's opener got them. */
  const menuFor = async (s: ReturnType<typeof renderCard>, name: string): Promise<{ labels: string[]; actions: { label: string; onClick: () => void; disabledReason?: string }[] }> => {
    await userEvent.click(screen.getByRole('button', { name: `More options for ${name}` }))
    const actions: CardAction[] = vi.mocked(s.onMemberMenu).mock.calls.at(-1)?.[2] ?? []
    return { labels: actions.map((a) => a.label), actions }
  }

  it("opens a member's passport from the row, and shows the #tag of an unclaimed name", async () => {
    const s = renderCard('member')
    await openMembers()
    expect(screen.getByText('#1234')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: "View Plain's profile" }))
    expect(s.onViewProfile).toHaveBeenCalledWith('0xabcd1234')
  })

  it("gives the user's own row no friendship button and no menu", async () => {
    renderCard('member')
    await openMembers()
    expect(screen.queryByRole('button', { name: 'More options for Me' })).toBeNull()
    expect(screen.getAllByRole('button', { name: /ADD FRIEND/ })).toHaveLength(3)
  })

  it.each([
    ['none', /ADD FRIEND/, 'add'],
    ['incoming', /ACCEPT FRIEND/, 'accept'],
    ['requested', /Cancel Request/, 'cancel'],
    ['blocked', /Unblock/, 'unblock']
  ] as const)('a %s member gets the friendship button that runs %s', async (rel, name, action) => {
    const s = renderCard('member', { relationship: (a: string) => (a === plain.address ? rel : 'friend') })
    await openMembers()
    await userEvent.click(screen.getByRole('button', { name }))
    expect(s.onFriend).toHaveBeenCalledWith(plain, action)
  })

  it("uses the friendship the member's row carries while the friends list has no answer", async () => {
    const s = renderCard('member', { members: listOf([owner, { ...mod, friendship: 'friend' }, { ...plain, friendship: 'requested' }, me]) })
    await openMembers()
    // the owner's row says nothing: none
    expect(screen.getAllByRole('button', { name: /ADD FRIEND/ })).toHaveLength(1)
    await userEvent.click(screen.getByRole('button', { name: /Cancel Request/ }))
    expect(s.onFriend).toHaveBeenCalledWith(expect.objectContaining({ address: plain.address }), 'cancel')
  })

  it("lets the friends list's answer win over the row's friendship", async () => {
    renderCard('member', { relationship: () => 'none', members: listOf([owner, { ...mod, friendship: 'friend' }, { ...plain, friendship: 'requested' }, me]) })
    await openMembers()
    expect(screen.getAllByRole('button', { name: /ADD FRIEND/ })).toHaveLength(3)
  })

  it('marks a claimed name with the verified badge and an unclaimed one with its #tag', async () => {
    renderCard('member')
    await openMembers()
    const row = (name: string): HTMLElement => screen.getByRole('button', { name: `View ${name}'s profile` })
    expect(within(row('Boss')).getByLabelText('verified')).toBeInTheDocument()
    expect(within(row('Plain')).queryByLabelText('verified')).toBeNull()
  })

  it('says the members are loading until the first page arrives, with no detail needed', async () => {
    const s = renderCard('member', { detail: null, members: listOf([], { loading: true }) })
    await openMembers()
    // the members' placeholder rows, and the events still to arrive
    expect(screen.getAllByRole('status', { name: 'Loading' })).toHaveLength(2)
    s.rerender({ detail: null, members: withMembers })
    expect(screen.getAllByRole('status', { name: 'Loading' })).toHaveLength(1)
    expect(screen.getByRole('button', { name: "View Plain's profile" })).toBeInTheDocument()
  })

  it('says the members could not be read and reads them again on RETRY, and says an empty list is empty', async () => {
    const onLoadMembers = vi.fn()
    const s = renderCard('member', { members: listOf([], { failed: true }), onLoadMembers })
    await openMembers()
    expect(screen.getByText('There was an error loading this list. Please try again.')).toBeInTheDocument()
    expect(screen.queryByText('No members to show.')).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'RETRY' }))
    expect(onLoadMembers).toHaveBeenCalledTimes(1)
    s.rerender({ members: listOf([]), onLoadMembers })
    expect(screen.getByText('No members to show.')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'RETRY' })).toBeNull()
  })

  it('reads the next page of members when the end of the list comes into view, and not once all are shown', async () => {
    const seen: Array<() => void> = []
    class Observer {
      constructor(private readonly cb: (entries: Array<{ isIntersecting: boolean }>) => void) {}
      observe(): void {
        seen.push(() => this.cb([{ isIntersecting: true }]))
      }
      disconnect(): void {}
    }
    vi.stubGlobal('IntersectionObserver', Observer)
    try {
      const onLoadMoreMembers = vi.fn()
      const s = renderCard('member', { members: listOf(members, { total: 9 }), onLoadMoreMembers })
      await openMembers()
      expect(seen).toHaveLength(1)
      act(() => seen[0]())
      expect(onLoadMoreMembers).toHaveBeenCalledTimes(1)
      // the page on its way shows its spinner
      s.rerender({ members: listOf(members, { total: 9, loadingMore: true }), onLoadMoreMembers })
      expect(document.querySelector('[class*="loadingMore"]')).not.toBeNull()
      // every member shown: nothing left to watch for
      seen.length = 0
      s.rerender({ members: listOf(members), onLoadMoreMembers })
      expect(document.querySelector('[class*="loadingMore"]')).toBeNull()
      expect(seen).toHaveLength(0)
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('gives a friend no friendship button', async () => {
    renderCard('member', { relationship: () => 'friend' })
    await openMembers()
    expect(screen.queryByRole('button', { name: /ADD FRIEND|ACCEPT FRIEND|Cancel Request|Unblock/ })).toBeNull()
  })

  it('a plain member gets no owner or moderator actions', async () => {
    const s = renderCard('member')
    await openMembers()
    expect((await menuFor(s, 'Mod')).labels).toEqual([])
  })

  it("the owner can demote a moderator, hand over, remove or ban; promote a member", async () => {
    const s = renderCard('owner')
    await openMembers()
    expect((await menuFor(s, 'Mod')).labels).toEqual(['Demote Moderator', 'Make Community Owner', 'Remove Member', 'Ban'])
    expect((await menuFor(s, 'Plain')).labels).toEqual(['Promote Moderator', 'Make Community Owner', 'Remove Member', 'Ban'])
  })

  it('a moderator can remove or ban plain members only', async () => {
    const s = renderCard('moderator')
    await openMembers()
    expect((await menuFor(s, 'Plain')).labels).toEqual(['Remove Member', 'Ban'])
    expect((await menuFor(s, 'Mod')).labels).toEqual([])
    expect((await menuFor(s, 'Boss')).labels).toEqual([])
  })

  it('greys out handing over to a member without a NAME, with the reason', async () => {
    const s = renderCard('owner')
    await openMembers()
    const { actions } = await menuFor(s, 'Plain')
    expect(actions.find((a) => a.label === 'Make Community Owner')?.disabledReason).toBe('Community ownership can only be transferred to users who own a NAME.')
    expect(actions.find((a) => a.label === 'Remove Member')?.disabledReason).toBeUndefined()
  })

  it('promotes at once', async () => {
    const s = renderCard('owner')
    await openMembers()
    const { actions } = await menuFor(s, 'Plain')
    await act(async () => actions.find((a) => a.label === 'Promote Moderator')?.onClick())
    expect(s.onMemberAction).toHaveBeenCalledWith('c1', '0xabcd1234', 'promote')
  })

  it.each([
    ['Remove Member', 'Are you sure you want to remove [Plain] from the [Builders] Community?', 'KICK', 'kick'],
    ['Ban', 'Are you sure you want to ban [Plain] from the [Builders] Community?', 'BAN', 'ban']
  ] as const)('%s asks first', async (label, question, confirm, action) => {
    const s = renderCard('owner')
    await openMembers()
    const { actions } = await menuFor(s, 'Plain')
    act(() => actions.find((a) => a.label === label)?.onClick())
    expect(await screen.findByText(question)).toBeInTheDocument()
    expect(s.onMemberAction).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('button', { name: confirm }))
    expect(s.onMemberAction).toHaveBeenCalledWith('c1', '0xabcd1234', action)
  })

  it('asks before handing over ownership, and does nothing on CANCEL', async () => {
    const s = renderCard('owner')
    await openMembers()
    const { actions } = await menuFor(s, 'Mod')
    act(() => actions.find((a) => a.label === 'Make Community Owner')?.onClick())
    expect(await screen.findByText('Transferring Community Ownership to Mod')).toBeInTheDocument()
    expect(screen.getByText(/you will be demoted from Owner to Moderator/)).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'CANCEL' }))
    expect(s.onMemberAction).not.toHaveBeenCalled()
  })

  it('keeps the hold when the new action clears an earlier error', async () => {
    const s = renderCard('owner', { failure: { action: 'kick' } })
    await openMembers()
    const { actions } = await menuFor(s, 'Mod')
    await act(async () => actions.find((a) => a.label === 'Demote Moderator')?.onClick())
    s.rerender({ failure: null })
    expect(screen.getByRole('button', { name: 'More options for Mod' })).toBeDisabled()
  })

  it("releases a member's menu when the action fails", async () => {
    const s = renderCard('owner')
    await openMembers()
    const { actions } = await menuFor(s, 'Mod')
    await act(async () => actions.find((a) => a.label === 'Demote Moderator')?.onClick())
    s.rerender({ failure: { action: 'demote' } })
    expect(screen.getByRole('button', { name: 'More options for Mod' })).toBeEnabled()
  })

  it('does nothing when Remove Member is cancelled', async () => {
    const s = renderCard('owner')
    await openMembers()
    const { actions } = await menuFor(s, 'Plain')
    act(() => actions.find((a) => a.label === 'Remove Member')?.onClick())
    await userEvent.click(await screen.findByRole('button', { name: 'CANCEL' }))
    expect(s.onMemberAction).not.toHaveBeenCalled()
    expect(screen.getByRole('button', { name: 'More options for Plain' })).toBeEnabled()
  })

  it("offers no row controls until the user's own profile is known", async () => {
    renderCard('owner', { me: null })
    await openMembers()
    expect(screen.queryByRole('button', { name: /More options for/ })).toBeNull()
    expect(screen.queryByRole('button', { name: /ADD FRIEND/ })).toBeNull()
  })

  it("holds a member's menu while an action on them runs, until the members come back", async () => {
    const s = renderCard('owner')
    await openMembers()
    const { actions } = await menuFor(s, 'Mod')
    await act(async () => actions.find((a) => a.label === 'Demote Moderator')?.onClick())
    expect(s.onMemberAction).toHaveBeenCalledWith('c1', '0xmod', 'demote')
    expect(screen.getByRole('button', { name: 'More options for Mod' })).toBeDisabled()
    s.rerender({ members: listOf([owner, { ...mod, role: 'member' }, plain, me]) })
    expect(screen.getByRole('button', { name: 'More options for Mod' })).toBeEnabled()
  })
})
