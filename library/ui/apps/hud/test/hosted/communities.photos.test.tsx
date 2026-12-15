// The community card's Places and Photos tabs: a place's owner under its title, the plus beside
// PLACES that links a place, a World's access said on its card, the empty texts, and the photos
// taken at the community's places: 15 a page, read once the card's places are, opened in the photo
// viewer.
import { describe, it, expect, vi, afterEach } from 'vitest'
import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { CommunityModal, NO_PHOTOS, NO_PLACES, SECTION_LOAD_ERROR, openCommunityModal } from '../../features/communities/CommunityModal'
import { SessionProvider } from '../../features/session/SessionContext'
import { PopupHost, resetPopups } from '../../design'
import type { Community, CommunityDetailMessage, CommunityPlace, GalleryPhoto } from '@explorer-core/engine/protocol'
import { COMMUNITY_PHOTOS_PAGE, type CommunityPhotos } from '../../features/session/useEngineSession'
import { enterAsGuest, fakeSession, renderSession } from '../harness'

afterEach(resetPopups)

const community = (role: string): Community => ({ id: 'c1', name: 'Builders', description: '', membersCount: 3, role, ownerName: 'Owner', privacy: 'public' })
const photo = (n: number): GalleryPhoto => ({ id: `ph${n}`, url: `https://img/${n}.png`, thumbnailUrl: `https://img/${n}-t.png`, dateTime: String(1_700_000_000 + n), isPublic: true })
const held = (list: GalleryPhoto[], over: Partial<CommunityPhotos> = {}): CommunityPhotos => ({ id: 'c1', photos: list, total: list.length, loading: false, loadingMore: false, done: true, failed: false, moreFailed: false, ...over })
const detailWith = (places: CommunityPlace[]): CommunityDetailMessage => ({ kind: 'communityDetail', id: 'c1', places })
// read and empty, so the events column shows no loading line of its own
const NO_EVENTS = { id: 'c1', events: [], total: 0, loading: false, loadingMore: false }
const place = (id: string): CommunityPlace => ({ id, title: id, positions: '1,2' })
const world: CommunityPlace = {
  id: 'w-1',
  title: 'Mansion',
  positions: 'me.dcl.eth',
  detail: { id: 'w-1', title: 'Mansion', description: '', image: '', positions: ['0,0'], owner: null, world: true, world_name: 'me.dcl.eth' }
}

function renderCard(role: string, { photos = null, places = [], session }: { photos?: CommunityPhotos | null; places?: CommunityPlace[]; session?: ReturnType<typeof fakeSession> } = {}) {
  const spies = { onEdit: vi.fn(), onOpenPhoto: vi.fn(), onLoadMorePhotos: vi.fn(), onRetryPhotos: vi.fn() }
  const card = (
    <>
      <PopupHost />
      <CommunityModal community={community(role)} detail={detailWith(places)} photos={photos} events={NO_EVENTS} {...spies} onJoin={vi.fn()} onRequestToJoin={vi.fn()} onCancelRequest={vi.fn()} onLeave={vi.fn()} onOpenChat={vi.fn()} onClose={vi.fn()} />
    </>
  )
  render(session != null ? <SessionProvider value={session}>{card}</SessionProvider> : card)
  return spies
}
const openTab = async (name: 'PLACES' | 'PHOTOS'): Promise<void> => userEvent.click(screen.getByRole('tab', { name }))

describe('community card places', () => {
  it('gives owners and moderators a plus beside PLACES that opens the Edit Community form, while the tab only opens Places', async () => {
    for (const role of ['owner', 'moderator']) {
      const s = renderCard(role)
      await userEvent.click(screen.getByRole('button', { name: 'Add place' }))
      expect(s.onEdit).toHaveBeenCalledTimes(1)
      // a button of its own, beside the tab rather than inside it
      expect(screen.getByRole('button', { name: 'Add place' }).closest('[role="tab"]')).toBeNull()
      const places = screen.getByRole('tab', { name: 'PLACES' })
      await userEvent.click(places)
      expect(places).toHaveAttribute('aria-selected', 'true')
      expect(s.onEdit).toHaveBeenCalledTimes(1)
      document.body.innerHTML = ''
    }
    renderCard('member')
    expect(screen.queryByRole('button', { name: 'Add place' })).toBeNull()
  })

  it('tells a member that no place is linked, and an owner nothing beside ADD PLACE', async () => {
    renderCard('member')
    await openTab('PLACES')
    expect(screen.getByText(NO_PLACES)).toBeInTheDocument()
    expect(NO_PLACES).toBe('No Places linked to this Community yet.')
    document.body.innerHTML = ''
    renderCard('owner')
    await openTab('PLACES')
    expect(screen.queryByText(NO_PLACES)).toBeNull()
    expect(screen.getByRole('button', { name: /ADD PLACE/ })).toBeInTheDocument()
  })

  it("shows the place's creator under its title, from the places service's row", async () => {
    const withOwner: CommunityPlace = { id: 'pl-1', title: 'Plaza', positions: '3,4', detail: { id: 'pl-1', title: 'Plaza', description: '', image: '', positions: ['3,4'], base_position: '3,4', owner: null, contact_name: 'Kimbo' } }
    renderCard('member', { places: [withOwner], session: fakeSession() })
    await openTab('PLACES')
    expect(screen.getByText('Kimbo')).toBeInTheDocument()
  })

  it('shows no creator for a place the places service did not answer', async () => {
    renderCard('member', { places: [place('Plaza')], session: fakeSession() })
    await openTab('PLACES')
    expect(screen.getByText('Plaza')).toBeInTheDocument()
    expect(screen.queryByText('Kimbo')).toBeNull()
  })

  // The Places page says a World's access on its card: a password one offers ENTER PASSWORD, an
  // invite-only one says so and offers no jump. The community card's tile says the same.
  it('says Invited only on a World that lets only its invited players in, with no jump', async () => {
    const session = fakeSession()
    vi.mocked(session.places.worldAccess).mockResolvedValue('denied')
    renderCard('member', { places: [world], session })
    await openTab('PLACES')
    expect(await screen.findByText('Invited only')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /Enter password|Jump in/ })).toBeNull()
  })

  it('offers ENTER PASSWORD on a World that asks one, and JUMP IN on one the player is invited to', async () => {
    const asks = fakeSession()
    vi.mocked(asks.places.worldAccess).mockResolvedValue('password')
    renderCard('member', { places: [world], session: asks })
    await openTab('PLACES')
    expect(await screen.findByRole('button', { name: 'Enter password for Mansion' })).toBeInTheDocument()
    expect(screen.queryByText('Invited only')).toBeNull()
    document.body.innerHTML = ''
    const invited = fakeSession()
    vi.mocked(invited.places.worldAccess).mockResolvedValue('invited')
    renderCard('member', { places: [world], session: invited })
    await openTab('PLACES')
    expect(await screen.findByRole('button', { name: 'Jump in to Mansion' })).toBeInTheDocument()
    expect(screen.queryByText('Invited only')).toBeNull()
  })
})

describe('community card photos', () => {
  it('says there are no photos, and nothing more to a member', async () => {
    renderCard('member', { photos: held([]) })
    await openTab('PHOTOS')
    expect(screen.getByText(NO_PHOTOS)).toBeInTheDocument()
    expect(NO_PHOTOS).toBe('No photos here yet!')
    expect(screen.queryByText(/Public photos taken at LANDs or Worlds/)).toBeNull()
  })

  it('tells owners and moderators where photos come from, with a way to the Edit Community form', async () => {
    for (const role of ['owner', 'moderator']) {
      const s = renderCard(role, { photos: held([]) })
      await openTab('PHOTOS')
      expect(screen.getByText(NO_PHOTOS).parentElement).toHaveTextContent(
        'Public photos taken at LANDs or Worlds linked to your Community will appear here. Open the Community Editor to link your Places to this Community.'
      )
      await userEvent.click(screen.getByRole('button', { name: 'Community Editor' }))
      expect(s.onEdit).toHaveBeenCalledTimes(1)
      document.body.innerHTML = ''
    }
  })

  it('waits while the photos are read', async () => {
    renderCard('member', { photos: null })
    await openTab('PHOTOS')
    expect(screen.queryByText(NO_PHOTOS)).toBeNull()
    expect(screen.getByRole('status', { name: 'Loading' })).toBeInTheDocument()
  })

  it('says a failed read failed, and reads again on RETRY', async () => {
    const s = renderCard('member', { photos: held([], { failed: true }) })
    await openTab('PHOTOS')
    expect(screen.getByText(SECTION_LOAD_ERROR)).toBeInTheDocument()
    expect(screen.queryByText(NO_PHOTOS)).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'RETRY' }))
    expect(s.onRetryPhotos).toHaveBeenCalledTimes(1)
  })

  it('keeps the photos held when a later page failed, and reads that page again on RETRY', async () => {
    const s = renderCard('member', { photos: held([photo(0), photo(1)], { total: 30, done: false, moreFailed: true }) })
    await openTab('PHOTOS')
    expect(screen.getAllByRole('button', { name: /^Open photo/ })).toHaveLength(2)
    expect(screen.getByText(SECTION_LOAD_ERROR)).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'RETRY' }))
    expect(s.onLoadMorePhotos).toHaveBeenCalledTimes(1)
    expect(s.onRetryPhotos).not.toHaveBeenCalled()
  })

  it('opens a photo by its place in the list', async () => {
    const s = renderCard('member', { photos: held([photo(0), photo(1), photo(2)]) })
    await openTab('PHOTOS')
    expect(screen.getAllByRole('button', { name: /^Open photo/ })).toHaveLength(3)
    await userEvent.click(screen.getByRole('button', { name: 'Open photo 2' }))
    expect(s.onOpenPhoto).toHaveBeenCalledWith(1)
  })
})

describe('community photos viewer', () => {
  function openCard(photos: CommunityPhotos) {
    const session = fakeSession()
    const onClosed = vi.fn()
    session.communities = { ...session.communities, cards: { c1: community('member') }, detail: detailWith([place('pl-1')]), photos, loadMorePhotos: vi.fn(), open: true, toggle: vi.fn() }
    render(
      <SessionProvider value={session}>
        <PopupHost />
      </SessionProvider>
    )
    act(() => {
      openCommunityModal('c1', onClosed)
    })
    return { session, onClosed }
  }

  it("opens the pressed photo in the viewer, read-only, and reads that photo's details", async () => {
    const { session } = openCard(held([photo(0), photo(1)]))
    await openTab('PHOTOS')
    await userEvent.click(screen.getByRole('button', { name: 'Open photo 2' }))
    const viewer = await screen.findByRole('dialog', { name: 'Photo' })
    expect(viewer).toBeInTheDocument()
    await waitFor(() => expect(session.gallery.loadPhoto).toHaveBeenCalledWith('ph1'))
    // someone else's photo: nothing to delete
    expect(screen.queryByRole('button', { name: 'Delete' })).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'Previous photo' }))
    await waitFor(() => expect(session.gallery.loadPhoto).toHaveBeenCalledWith('ph0'))
  })

  it('reads the next page when the viewer nears the last photo held', async () => {
    const { session } = openCard(held(Array.from({ length: 6 }, (_, i) => photo(i)), { total: 30, done: false }))
    await openTab('PHOTOS')
    await userEvent.click(screen.getByRole('button', { name: 'Open photo 1' }))
    await screen.findByRole('dialog', { name: 'Photo' })
    await userEvent.click(screen.getByRole('button', { name: 'Next photo' }))
    await userEvent.click(screen.getByRole('button', { name: 'Next photo' }))
    expect(session.communities.loadMorePhotos).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('button', { name: 'Next photo' }))
    expect(session.communities.loadMorePhotos).toHaveBeenCalledTimes(1)
  })

  it("shows no other card's photos", async () => {
    openCard(held([photo(0)], { id: 'c2' }))
    await openTab('PHOTOS')
    expect(screen.queryByRole('button', { name: /^Open photo/ })).toBeNull()
  })
})

describe('community photos session', () => {
  const page = (from: number, count: number): GalleryPhoto[] => Array.from({ length: count }, (_, i) => photo(from + i))
  const detail = (places: string[]): CommunityDetailMessage => detailWith(places.map(place))

  it("reads the first 15 once the card's places are in, then the next page, and stops at the count", async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadDetail('c1'))
    expect(h.session().communities.photos).toBeNull()
    expect(h.driver.sentOf('getCommunityPhotos')).toHaveLength(0)
    act(() => h.driver.emit(detail(['pl-1'])))
    expect(COMMUNITY_PHOTOS_PAGE).toBe(15)
    expect(h.driver.last('getCommunityPhotos')).toEqual({ kind: 'getCommunityPhotos', id: 'c1', offset: 0, limit: 15 })
    expect(h.session().communities.photos?.loading).toBe(true)
    act(() => h.driver.emit({ kind: 'communityPhotos', id: 'c1', offset: 0, photos: page(0, 15), total: 20 }))
    expect(h.session().communities.photos).toMatchObject({ loading: false, done: false, total: 20 })
    act(() => h.session().communities.loadMorePhotos())
    // one page at a time
    act(() => h.session().communities.loadMorePhotos())
    expect(h.driver.sentOf('getCommunityPhotos')).toHaveLength(2)
    expect(h.driver.last('getCommunityPhotos')).toEqual({ kind: 'getCommunityPhotos', id: 'c1', offset: 15, limit: 15 })
    act(() => h.driver.emit({ kind: 'communityPhotos', id: 'c1', offset: 15, photos: page(15, 5), total: 20 }))
    expect(h.session().communities.photos?.photos).toHaveLength(20)
    expect(h.session().communities.photos?.done).toBe(true)
    act(() => h.session().communities.loadMorePhotos())
    expect(h.driver.sentOf('getCommunityPhotos')).toHaveLength(2)
  })

  it('asks for nothing when the community has no places', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadDetail('c1'))
    act(() => h.driver.emit(detail([])))
    expect(h.driver.sentOf('getCommunityPhotos')).toHaveLength(0)
    expect(h.session().communities.photos).toMatchObject({ id: 'c1', photos: [], loading: false, done: true })
  })

  it("reads the photos again when the card's places change, and not when they are the same", async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadDetail('c1'))
    act(() => h.driver.emit(detail(['pl-1', 'pl-2'])))
    act(() => h.driver.emit({ kind: 'communityPhotos', id: 'c1', offset: 0, photos: page(0, 3), total: 3 }))
    // the same places (a member action read the card again)
    act(() => h.driver.emit(detail(['pl-1', 'pl-2'])))
    expect(h.driver.sentOf('getCommunityPhotos')).toHaveLength(1)
    expect(h.session().communities.photos?.photos).toHaveLength(3)
    // a place removed
    act(() => h.driver.emit(detail(['pl-1'])))
    expect(h.driver.sentOf('getCommunityPhotos')).toHaveLength(2)
    expect(h.session().communities.photos).toMatchObject({ photos: [], loading: true })
  })

  it("keeps out another card's page and a page it did not ask for last", async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadDetail('c1'))
    act(() => h.driver.emit(detail(['pl-1'])))
    act(() => h.driver.emit({ kind: 'communityPhotos', id: 'c2', offset: 0, photos: page(0, 2), total: 2 }))
    act(() => h.driver.emit({ kind: 'communityPhotos', id: 'c1', offset: 15, photos: page(15, 2), total: 17 }))
    expect(h.session().communities.photos).toMatchObject({ photos: [], loading: true })
  })

  it('keeps each photo once when a later page repeats one, and ends on an empty page', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadDetail('c1'))
    act(() => h.driver.emit(detail(['pl-1'])))
    act(() => h.driver.emit({ kind: 'communityPhotos', id: 'c1', offset: 0, photos: page(0, 15), total: 100 }))
    act(() => h.session().communities.loadMorePhotos())
    act(() => h.driver.emit({ kind: 'communityPhotos', id: 'c1', offset: 15, photos: page(14, 15), total: 100 }))
    expect(h.session().communities.photos?.photos).toHaveLength(29)
    act(() => h.session().communities.loadMorePhotos())
    act(() => h.driver.emit({ kind: 'communityPhotos', id: 'c1', offset: 30, photos: [], total: 100 }))
    expect(h.session().communities.photos?.done).toBe(true)
  })

  it('marks a failed first page, reads it again on retry, and keeps the photos held when a later page fails', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadDetail('c1'))
    act(() => h.driver.emit(detail(['pl-1'])))
    act(() => h.driver.emit({ kind: 'communityPhotos', id: 'c1', offset: 0, photos: [], total: 0, failed: true }))
    expect(h.session().communities.photos).toMatchObject({ failed: true, loading: false })
    act(() => h.session().communities.loadMorePhotos())
    expect(h.driver.sentOf('getCommunityPhotos')).toHaveLength(1)
    act(() => h.session().communities.retryPhotos())
    expect(h.driver.sentOf('getCommunityPhotos')).toHaveLength(2)
    act(() => h.driver.emit({ kind: 'communityPhotos', id: 'c1', offset: 0, photos: page(0, 15), total: 40 }))
    act(() => h.session().communities.loadMorePhotos())
    act(() => h.driver.emit({ kind: 'communityPhotos', id: 'c1', offset: 15, photos: [], total: 0, failed: true }))
    expect(h.session().communities.photos).toMatchObject({ failed: false, moreFailed: true, loadingMore: false, done: false })
    expect(h.session().communities.photos?.photos).toHaveLength(15)
    act(() => h.session().communities.loadMorePhotos())
    expect(h.driver.last('getCommunityPhotos')).toEqual({ kind: 'getCommunityPhotos', id: 'c1', offset: 15, limit: 15 })
    expect(h.driver.sentOf('getCommunityPhotos')).toHaveLength(4)
    expect(h.session().communities.photos).toMatchObject({ moreFailed: false, loadingMore: true })
    act(() => h.driver.emit({ kind: 'communityPhotos', id: 'c1', offset: 15, photos: page(15, 15), total: 40 }))
    expect(h.session().communities.photos).toMatchObject({ moreFailed: false, loadingMore: false, done: false })
    expect(h.session().communities.photos?.photos).toHaveLength(30)
  })

  it('drops the photos when another card opens', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadDetail('c1'))
    act(() => h.driver.emit(detail(['pl-1'])))
    act(() => h.driver.emit({ kind: 'communityPhotos', id: 'c1', offset: 0, photos: page(0, 2), total: 2 }))
    act(() => h.session().communities.loadDetail('c2'))
    expect(h.session().communities.photos).toBeNull()
  })
})
