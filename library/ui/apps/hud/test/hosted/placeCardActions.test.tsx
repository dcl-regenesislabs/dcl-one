import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi, type Mock, type MockInstance } from 'vitest'
import { clearPlacesCache } from '@explorer-core/features/places/placesApi'
import * as analytics from '@explorer-core/lib/analytics'
import { setPlaceLike } from '@explorer-core/features/map/mapApi'
import type { EngineSession } from '../../features/session/useEngineSession'
import { PopupHost, resetPopups } from '../../design'
import { PlaceCard } from '../../features/places/PlaceCard'
import { placeJumpLink, placeShareUrl } from '../../features/places/placeDetailFormat'
import { PlacesPage } from '../../features/places/PlacesPage'
import { SessionProvider } from '../../features/session/SessionContext'
import { fakeSession, renderSettled } from '../harness'

vi.mock('@explorer-core/features/map/mapApi', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@explorer-core/features/map/mapApi')>()),
  setPlaceLike: vi.fn()
}))

const parcel = { id: 'p1', title: 'Plaza', description: '', image: '', positions: ['1,1'], base_position: '1,1', owner: null }
const world = { ...parcel, world: true, world_name: 'plaza.dcl.eth' }

describe('Places browser cards', () => {
  it('keeps the detail and travel actions independent and reads signed votes on interaction', async () => {
    const session = fakeSession()
    const onOpen = vi.fn()
    const onTravel = vi.fn(() => true)
    render(<SessionProvider value={session}><PlaceCard place={parcel} onClick={onOpen} onTravel={onTravel} /></SessionProvider>)
    expect(session.places.readSigned).not.toHaveBeenCalled()
    const title = screen.getByRole('button', { name: 'Plaza' })
    fireEvent.focus(title)
    await waitFor(() => expect(session.places.readSigned).toHaveBeenCalledWith('p1'))
    fireEvent.click(title)
    expect(onOpen).toHaveBeenCalledTimes(1)
    expect(onTravel).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole('button', { name: 'Jump in to Plaza' }))
    expect(onTravel).toHaveBeenCalledWith(parcel)
    expect(onOpen).toHaveBeenCalledTimes(1)
  })

  it.each(['password', 'denied'] as const)('keeps direct travel unavailable when the World returns %s', async (access) => {
    const session = fakeSession()
    vi.mocked(session.places.worldAccess).mockResolvedValue(access)
    const onTravel = vi.fn(() => true)
    render(<SessionProvider value={session}><PlaceCard place={world} onClick={vi.fn()} onTravel={onTravel} /></SessionProvider>)
    expect(screen.queryByRole('button', { name: 'Jump in to Plaza' })).toBeNull()
    expect(session.places.worldAccess).not.toHaveBeenCalled()
    fireEvent.pointerEnter(screen.getByRole('button', { name: 'Plaza' }))
    if (access === 'password') {
      fireEvent.click(await screen.findByRole('button', { name: 'Enter password for Plaza' }))
      expect(onTravel).toHaveBeenCalledWith(world)
    } else {
      expect(await screen.findByText('Invited only')).toBeInTheDocument()
      expect(onTravel).not.toHaveBeenCalled()
    }
    expect(screen.queryByRole('button', { name: 'Jump in to Plaza' })).toBeNull()
  })

  it('should check only the focused World and withhold travel until the current wallet receives its own verdict', async () => {
    const session = fakeSession()
    let resolveAccess!: (verdict: 'denied') => void
    vi.mocked(session.places.worldAccess)
      .mockResolvedValueOnce('invited')
      .mockReturnValueOnce(new Promise(resolve => { resolveAccess = resolve }))
    const view = (current: EngineSession) => (
      <SessionProvider value={current}>
        <PlaceCard place={world} onClick={vi.fn()} onTravel={() => true} />
        <PlaceCard place={{ ...world, id: 'p2', title: 'Other World', world_name: 'other.dcl.eth' }} onClick={vi.fn()} onTravel={() => true} />
      </SessionProvider>
    )
    const { rerender } = render(view(session))
    expect(session.places.worldAccess).not.toHaveBeenCalled()
    fireEvent.focus(screen.getByRole('button', { name: 'Plaza' }))
    expect(await screen.findByRole('button', { name: 'Jump in to Plaza' })).toBeInTheDocument()
    expect(session.places.worldAccess).toHaveBeenCalledTimes(1)
    const other = { ...session, profile: { ...session.profile, data: { ...session.profile.data, address: '0xother' } } } as EngineSession
    rerender(view(other))
    expect(screen.queryByRole('button', { name: 'Jump in to Plaza' })).toBeNull()
    expect(vi.mocked(session.places.worldAccess).mock.calls).toEqual([['plaza.dcl.eth'], ['plaza.dcl.eth']])
    await act(async () => resolveAccess('denied'))
    expect(screen.getByText('Invited only')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Jump in to Plaza' })).toBeNull()
  })

  it('should show the catalogue share, not likes over all votes', () => {
    render(<SessionProvider value={fakeSession()}><PlaceCard place={{ ...parcel, likes: 410, dislikes: 18, like_rate: 0.9818182 }} onClick={vi.fn()} onTravel={() => true} /></SessionProvider>)
    expect(screen.getByText('98%')).toBeInTheDocument()
    expect(screen.queryByText('96%')).toBeNull()
  })

  describe('when a vote is confirmed', () => {
    const rated = { ...parcel, likes: 410, dislikes: 18, like_rate: 0.9818182 }

    it('should show the share the catalogue reads after the vote, not the raw counts of the answer', async () => {
      const session = fakeSession()
      vi.mocked(setPlaceLike).mockResolvedValueOnce({ likes: 411, dislikes: 18, user_like: true, user_dislike: false })
      vi.mocked(session.places.readSigned).mockResolvedValueOnce({ id: 'p1', like_rate: 0.99 })
      render(<SessionProvider value={session}><PlaceCard place={rated} onClick={vi.fn()} onTravel={() => true} /></SessionProvider>)
      fireEvent.click(screen.getByRole('button', { name: 'Like' }))
      expect(await screen.findByText('99%')).toBeInTheDocument()
      expect(screen.queryByText('96%')).toBeNull()
    })

    it('should hide the rating when the catalogue has no share, and keep a real zero percent', async () => {
      const session = fakeSession()
      // the raw counts would read 75% and 67%: none of the votes qualify yet, then only a dislike does
      vi.mocked(setPlaceLike)
        .mockResolvedValueOnce({ likes: 3, dislikes: 1, user_like: true, user_dislike: false })
        .mockResolvedValueOnce({ likes: 2, dislikes: 1, user_like: false, user_dislike: true })
      vi.mocked(session.places.readSigned)
        .mockResolvedValueOnce({ id: 'p1', like_rate: null })
        .mockResolvedValueOnce({ id: 'p1', like_rate: 0 })
      render(<SessionProvider value={session}><PlaceCard place={rated} onClick={vi.fn()} onTravel={() => true} /></SessionProvider>)
      fireEvent.click(screen.getByRole('button', { name: 'Like' }))
      await waitFor(() => expect(screen.queryByText('98%')).toBeNull())
      expect(screen.queryByText(/%$/)).toBeNull()
      await waitFor(() => expect(screen.getByRole('button', { name: 'Dislike' })).toBeEnabled())
      fireEvent.click(screen.getByRole('button', { name: 'Dislike' }))
      expect(await screen.findByText('0%')).toBeInTheDocument()
      expect(screen.queryByText('67%')).toBeNull()
    })

    it('should keep the last known rating when the catalogue read fails', async () => {
      const session = fakeSession()
      vi.mocked(setPlaceLike).mockResolvedValueOnce({ likes: 0, dislikes: 1, user_like: false, user_dislike: true })
      render(<SessionProvider value={session}><PlaceCard place={rated} onClick={vi.fn()} onTravel={() => true} /></SessionProvider>)
      fireEvent.click(screen.getByRole('button', { name: 'Dislike' }))
      await waitFor(() => expect(screen.getByRole('button', { name: 'Dislike' })).toHaveAttribute('aria-pressed', 'true'))
      await waitFor(() => expect(session.places.readSigned).toHaveBeenLastCalledWith('p1'))
      expect(screen.getByText('98%')).toBeInTheDocument()
      expect(screen.queryByText('0%')).toBeNull()
    })

    it('should let a later vote\'s read win over an earlier one that answers last', async () => {
      const session = fakeSession()
      let earlier!: (place: { id: string; like_rate: number }) => void
      vi.mocked(setPlaceLike)
        .mockResolvedValueOnce({ likes: 411, dislikes: 18, user_like: true, user_dislike: false })
        .mockResolvedValueOnce({ likes: 410, dislikes: 18, user_like: false, user_dislike: false })
      vi.mocked(session.places.readSigned)
        .mockReturnValueOnce(new Promise((resolve) => { earlier = resolve }))
        .mockResolvedValueOnce({ id: 'p1', like_rate: 0.97 })
      render(<SessionProvider value={session}><PlaceCard place={rated} onClick={vi.fn()} onTravel={() => true} /></SessionProvider>)
      const like = screen.getByRole('button', { name: 'Like' })
      fireEvent.click(like)
      await waitFor(() => expect(like).toHaveAttribute('aria-pressed', 'true'))
      await waitFor(() => expect(like).toBeEnabled())
      fireEvent.click(like)
      expect(await screen.findByText('97%')).toBeInTheDocument()
      await act(async () => earlier({ id: 'p1', like_rate: 0.5 }))
      expect(screen.getByText('97%')).toBeInTheDocument()
      expect(screen.queryByText('50%')).toBeNull()
    })

    it('should let a later vote in another view of the place win over this view\'s read that answers last', async () => {
      const session = fakeSession()
      let earlier!: (place: { id: string; like_rate: number }) => void
      vi.mocked(setPlaceLike)
        .mockResolvedValueOnce({ likes: 411, dislikes: 18, user_like: true, user_dislike: false })
        .mockResolvedValueOnce({ likes: 410, dislikes: 18, user_like: false, user_dislike: false })
      vi.mocked(session.places.readSigned)
        .mockReturnValueOnce(new Promise((resolve) => { earlier = resolve }))
        .mockResolvedValueOnce({ id: 'p1', like_rate: 0.97 })
      render(
        <SessionProvider value={session}>
          <div data-testid="first"><PlaceCard place={rated} onClick={vi.fn()} onTravel={() => true} /></div>
          <div data-testid="second"><PlaceCard place={rated} onClick={vi.fn()} onTravel={() => true} /></div>
        </SessionProvider>
      )
      const first = within(screen.getByTestId('first'))
      const second = within(screen.getByTestId('second'))
      fireEvent.click(first.getByRole('button', { name: 'Like' }))
      await waitFor(() => expect(second.getByRole('button', { name: 'Like' })).toHaveAttribute('aria-pressed', 'true'))
      await waitFor(() => expect(first.getByRole('button', { name: 'Like' })).toBeEnabled())
      fireEvent.click(second.getByRole('button', { name: 'Like' }))
      expect(await first.findByText('97%')).toBeInTheDocument()
      await act(async () => earlier({ id: 'p1', like_rate: 0.5 }))
      expect(first.getByText('97%')).toBeInTheDocument()
      expect(second.getByText('97%')).toBeInTheDocument()
      expect(screen.queryByText('50%')).toBeNull()
    })
  })

  describe('when Share is pressed on a card', () => {
    afterEach(() => {
      // the popup host is still mounted here
      act(() => resetPopups())
      vi.unstubAllGlobals()
      vi.restoreAllMocks()
    })

    const session = fakeSession()
    const referrer = session.profile.data?.address ?? null
    const shareOn = async (): Promise<HTMLElement> => {
      render(<SessionProvider value={session}><PopupHost /><PlaceCard place={parcel} onClick={vi.fn()} onTravel={() => true} /></SessionProvider>)
      const share = screen.getByRole('button', { name: 'Share' })
      await userEvent.click(share)
      return share
    }

    it('should open its menu and mark Share expanded until the menu closes', async () => {
      vi.spyOn(window, 'open').mockImplementation(() => null)
      const share = await shareOn()
      expect(within(screen.getByRole('menu')).getAllByRole('menuitem').map((row) => row.textContent)).toEqual(['Share on X', 'Copy link'])
      expect(share).toHaveAttribute('aria-expanded', 'true')
      fireEvent.click(screen.getByRole('menuitem', { name: 'Share on X' }))
      expect(screen.queryByRole('menu')).toBeNull()
      expect(share).toHaveAttribute('aria-expanded', 'false')
    })

    it('should copy the place link with the referrer and report it', async () => {
      const writeText = vi.fn(() => Promise.resolve())
      vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText } })
      const track = vi.spyOn(analytics, 'track').mockImplementation(() => undefined)
      await shareOn()
      fireEvent.click(screen.getByRole('menuitem', { name: 'Copy link' }))
      expect(writeText).toHaveBeenCalledWith(placeJumpLink(parcel, referrer))
      await waitFor(() => expect(track).toHaveBeenCalledWith('place_link_copied', expect.objectContaining({ place_id: 'p1' })))
      expect(screen.queryByRole('menu')).toBeNull()
    })

    it('should report no copy when the clipboard refuses the link', async () => {
      vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText: vi.fn(() => Promise.reject(new Error('not focused'))) } })
      const track = vi.spyOn(analytics, 'track').mockImplementation(() => undefined)
      await shareOn()
      fireEvent.click(screen.getByRole('menuitem', { name: 'Copy link' }))
      await act(async () => undefined)
      expect(track).not.toHaveBeenCalledWith('place_link_copied', expect.anything())
      expect(screen.queryByRole('menu')).toBeNull()
    })

    it('should open the place\'s post on X and report it', async () => {
      const open = vi.spyOn(window, 'open').mockImplementation(() => null)
      const track = vi.spyOn(analytics, 'track').mockImplementation(() => undefined)
      await shareOn()
      fireEvent.click(screen.getByRole('menuitem', { name: 'Share on X' }))
      expect(open).toHaveBeenCalledWith(placeShareUrl(parcel, referrer), '_blank', 'noopener')
      expect(track).toHaveBeenCalledWith('place_shared', expect.objectContaining({ place_id: 'p1' }))
    })
  })

  it('keeps onboarding selection independent of votes and travel', () => {
    const session = fakeSession()
    const onPick = vi.fn()
    render(<SessionProvider value={session}><PlaceCard place={world} onClick={onPick} /></SessionProvider>)
    fireEvent.click(screen.getByRole('button', { name: 'Plaza' }))
    expect(onPick).toHaveBeenCalledOnce()
    expect(screen.queryByRole('button', { name: 'Share' })).toBeNull()
    expect(session.places.worldAccess).not.toHaveBeenCalled()
  })
})

describe('when the startup lobby opens the recent Places grid', () => {
  const scene = { ...parcel, image: 'https://example.org/plaza.png', contact_name: 'Creator' }
  const places = { open: true, close: vi.fn(), toggle: vi.fn() }
  let teleport: Mock<(x: number, y: number) => 'sent'>
  let closeLobbyPlaces: Mock<() => void>
  let track: MockInstance<typeof analytics.track>

  beforeEach(async () => {
    clearPlacesCache()
    vi.stubGlobal('fetch', vi.fn((url: string) => Promise.resolve(new Response(JSON.stringify({
      ok: true,
      total: url.includes('/worlds') ? 0 : 1,
      data: url.includes('/worlds') ? [] : [scene]
    })))))
    track = vi.spyOn(analytics, 'track').mockImplementation(() => undefined)
    teleport = vi.fn(() => 'sent' as const)
    closeLobbyPlaces = vi.fn()
    const session = { ...fakeSession(), phase: 'lobby' as const }
    await renderSettled(
      <SessionProvider value={session}>
        <PlacesPage
          places={places}
          profile={session.profile}
          compact={{ onTravel: closeLobbyPlaces }}
          onNavigate={vi.fn()}
          onTeleport={teleport}
          onVisitWorld={() => 'refused'}
        />
      </SessionProvider>
    )
  })

  afterEach(() => {
    vi.unstubAllGlobals()
    vi.restoreAllMocks()
  })

  it('should attribute direct travel to the lobby section without recording a detail open', async () => {
    await userEvent.click(screen.getByRole('tab', { name: 'Recent' }))
    await userEvent.click(await screen.findByRole('button', { name: 'Jump in to Plaza' }))
    expect(teleport).toHaveBeenCalledOnce()
    expect(closeLobbyPlaces).toHaveBeenCalledOnce()
    expect(track).toHaveBeenCalledWith('place_jumped_in', expect.objectContaining({
      place_id: parcel.id,
      source: 'lobby',
      from_section: 'places_recent',
      is_startup: true
    }))
    expect(track).not.toHaveBeenCalledWith('place_card_clicked', expect.anything())
  })
})
