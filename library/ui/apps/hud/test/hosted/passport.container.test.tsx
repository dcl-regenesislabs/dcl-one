import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { screen, act, fireEvent, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { Passport, openPassport, passportPresence } from '../../features/profile/Passport'
import { SessionProvider } from '../../features/session/SessionContext'
import { fakeProfileState, fakeSession, renderSettled } from '../harness'
import { receiveProfile, seedProfiles, setProfileRequester } from '../../features/session/profileStore'
import { setPublicReelFetcher } from '../../features/gallery/publicReels'
import { PopupHost, closeTopPopup, openPopup, resetPopups } from '../../design'
import type { EngineSession } from '../../features/session/useEngineSession'
import type { Profile } from '@explorer-core/engine/protocol'
import { pending } from '@explorer-core/lib/analytics'
import passportStyles from '../../features/profile/ProfilePassport.module.css'

// COMPONENT: the smart <Passport userId> fetches the rich profile on open, renders identity-only from
// the profile store until it lands, and shows the presentational ProfilePassport; openPassport mounts it.
afterEach(resetPopups)

const request = vi.fn()
beforeEach(() => {
  request.mockClear()
  setProfileRequester(request)
  // The equipped items' sale lookup: nothing is on sale, and no request leaves the test.
  vi.stubGlobal('fetch', vi.fn(async () => Response.json({ data: [] })))
})
afterEach(() => vi.unstubAllGlobals())

async function renderWithSession(node: React.ReactNode, mutate?: (s: EngineSession) => void): Promise<EngineSession> {
  const s = fakeSession()
  mutate?.(s)
  await renderSettled(<SessionProvider value={s}>{node}</SessionProvider>)
  return s
}

const RICH: Profile = {
  address: '0xabc',
  name: 'Alice',
  picture: 'a.png',
  hasClaimedName: true,
  isGuest: false,
  description: 'gm from the plaza'
}

describe('Passport container', () => {
  it('fetches the rich profile on open and renders it', async () => {
    receiveProfile('0xabc', RICH)
    await renderWithSession(<Passport userId="0xabc" onClose={vi.fn()} />)
    expect(request).toHaveBeenCalledWith('0xabc', true, expect.any(Number))
    expect(screen.getByText('gm from the plaza')).toBeTruthy() // rich field from the fetched profile
  })

  it("asks for another user's mutual friends and shows them from the session", async () => {
    receiveProfile('0xabc', RICH)
    const s = await renderWithSession(<Passport userId="0xABC" onClose={vi.fn()} />, (s) => {
      s.profile = fakeProfileState({ data: { ...RICH, address: '0xme', name: 'Me' } })
      s.friends.mutuals = { '0xabc': [{ address: '0x1', name: 'Mojito' }, { address: '0x2', name: 'Sharknado' }] }
    })
    expect(s.friends.loadMutuals).toHaveBeenCalledWith('0xABC')
    expect(screen.getByText('2').parentElement).toHaveTextContent('2 Mutual')
  })

  it("shows a friend's presence, your own as online, and nobody else's", () => {
    const friends = {
      list: [
        { address: '0xAAA', name: 'Ana', status: 'online' as const },
        { address: '0xbbb', name: 'Bo', status: 'away' as const },
        { address: '0xccc', name: 'Cy', status: 'offline' as const }
      ]
    }
    expect(passportPresence(friends, '0xaaa', false)).toBe('online')
    expect(passportPresence(friends, '0xBBB', false)).toBe('away')
    expect(passportPresence(friends, '0xccc', false)).toBeUndefined()
    expect(passportPresence(friends, '0xddd', false)).toBeUndefined()
    expect(passportPresence(friends, '0xddd', true)).toBe('online')
  })

  it('draws the dot before the name of a friend whose presence the session knows', async () => {
    receiveProfile('0xabc', RICH)
    await renderWithSession(<Passport userId="0xABC" onClose={vi.fn()} />, (s) => {
      s.profile = fakeProfileState({ data: { ...RICH, address: '0xme', name: 'Me' } })
      s.friends.list = [{ address: '0xabc', name: 'Alice', status: 'away' }]
    })
    expect(screen.getByRole('img', { name: 'Away' })).toHaveAttribute('data-variant', 'name')
  })

  it('draws no dot for a player who is not a friend', async () => {
    receiveProfile('0xabc', RICH)
    await renderWithSession(<Passport userId="0xabc" onClose={vi.fn()} />, (s) => {
      s.profile = fakeProfileState({ data: { ...RICH, address: '0xme', name: 'Me' } })
      s.friends.list = [{ address: '0xother', name: 'Other', status: 'online' }]
    })
    expect(screen.queryByRole('img', { name: /^(Online|Away)$/ })).toBeNull()
  })

  it('draws the online dot on your own passport', async () => {
    receiveProfile('0xme', { ...RICH, address: '0xme', name: 'Me' })
    await renderWithSession(<Passport userId="0xme" onClose={vi.fn()} />, (s) => {
      s.profile = fakeProfileState({ data: { ...RICH, address: '0xme', name: 'Me' } })
    })
    expect(screen.getByRole('img', { name: 'Online' })).toHaveAttribute('data-variant', 'name')
  })

  it("asks for a player's friend count on open and shows it from the session", async () => {
    receiveProfile('0xabc', RICH)
    const s = await renderWithSession(<Passport userId="0xABC" onClose={vi.fn()} />, (s) => {
      s.profile = fakeProfileState({ data: { ...RICH, address: '0xme', name: 'Me' } })
      s.friends.friendCounts = { '0xabc': 34 }
    })
    expect(s.friends.loadFriendCount).toHaveBeenCalledTimes(1)
    expect(s.friends.loadFriendCount).toHaveBeenCalledWith('0xABC')
    expect(screen.getByText('34').parentElement).toHaveTextContent('34 Friends')
  })

  it('shows no friend count while the session holds none for the player', async () => {
    receiveProfile('0xabc', RICH)
    await renderWithSession(<Passport userId="0xabc" onClose={vi.fn()} />, (s) => {
      s.profile = fakeProfileState({ data: { ...RICH, address: '0xme', name: 'Me' } })
      s.friends.friendCounts = { '0xother': 5 }
    })
    expect(screen.queryByText(/Friends?$/)).toBeNull()
  })

  it('asks for your own friend count on your own passport', async () => {
    receiveProfile('0xme', { ...RICH, address: '0xme', name: 'Me' })
    const s = await renderWithSession(<Passport userId="0xme" onClose={vi.fn()} />, (s) => {
      s.profile = fakeProfileState({ data: { ...RICH, address: '0xme', name: 'Me' } })
      s.friends.friendCounts = { '0xme': 7 }
    })
    expect(s.friends.loadFriendCount).toHaveBeenCalledWith('0xme')
    expect(screen.getByText('7').parentElement).toHaveTextContent('7 Friends')
  })

  it('asks for the count again when your friendship with the player changes', async () => {
    receiveProfile('0xabc', RICH)
    const s = fakeSession()
    s.profile = fakeProfileState({ data: { ...RICH, address: '0xme', name: 'Me' } })
    const view = await renderSettled(
      <SessionProvider value={s}>
        <Passport userId="0xabc" onClose={vi.fn()} />
      </SessionProvider>
    )
    expect(s.friends.loadFriendCount).toHaveBeenCalledTimes(1)
    const befriended = { ...s, friends: { ...s.friends, list: [{ address: '0xabc', name: 'Alice', status: 'online' as const }] } }
    await act(async () => {
      view.rerender(
        <SessionProvider value={befriended}>
          <Passport userId="0xabc" onClose={vi.fn()} />
        </SessionProvider>
      )
    })
    expect(s.friends.loadFriendCount).toHaveBeenCalledTimes(2)
  })

  it('asks for no mutual friends on your own passport', async () => {
    receiveProfile('0xme', { ...RICH, address: '0xme', name: 'Me' })
    const s = await renderWithSession(<Passport userId="0xme" onClose={vi.fn()} />, (s) => {
      s.profile = fakeProfileState({ data: { ...RICH, address: '0xme', name: 'Me' } })
      s.friends.mutuals = { '0xme': [{ address: '0x1', name: 'Mojito' }] }
    })
    expect(s.friends.loadMutuals).not.toHaveBeenCalled()
    expect(screen.queryByText(/Mutual/)).toBeNull()
  })

  it('records a name claim only when leaving the editor for the marketplace', async () => {
    const profile = { ...RICH, address: '0xme', name: 'Me#1234', hasClaimedName: false }
    receiveProfile(profile.address, profile)
    await renderWithSession(
      <>
        <Passport userId={profile.address} onClose={vi.fn()} />
        <PopupHost />
      </>,
      (session) => { session.profile = fakeProfileState({ data: profile }) }
    )
    const open = vi.spyOn(window, 'open').mockImplementation(() => null)
    const from = pending().length
    const nameClaims = () => pending().slice(from).filter((event) => event.event === 'name_claim_requested')
    try {
      await userEvent.click(screen.getByRole('button', { name: 'CLAIM NAME' }))
      expect(nameClaims()).toEqual([])
      const editor = await screen.findByRole('dialog')
      expect(within(editor).getByText('Edit Username')).toBeInTheDocument()
      await userEvent.click(within(editor).getByRole('button', { name: 'CLAIM NAME' }))

      expect(nameClaims()).toHaveLength(1)
      expect(open).toHaveBeenCalledWith('https://decentraland.org/marketplace/names/claim', '_blank', 'noopener')
    } finally {
      open.mockRestore()
    }
  })

  it('renders identity-only from a roster seed while the fetch is in flight', async () => {
    seedProfiles([{ address: '0xabc', name: 'Alice', picture: 'a.png' }]) // no engine profile yet
    await renderWithSession(<Passport userId="0xabc" onClose={vi.fn()} />)
    expect(request).toHaveBeenCalledWith('0xabc', true, expect.any(Number))
    expect(screen.getByText('Alice')).toBeTruthy() // resolved from the roster
  })

  it('openPassport mounts the passport via the popup layer', async () => {
    receiveProfile('0xabc', RICH)
    await renderWithSession(<PopupHost />)
    act(() => {
      openPassport('0xabc')
    })
    expect(screen.getByText('gm from the plaza')).toBeTruthy()
  })

  it('openPassport puts the passport scrim on its backdrop', async () => {
    receiveProfile('0xabc', RICH)
    await renderWithSession(<PopupHost />)
    act(() => {
      openPassport('0xabc')
    })
    expect(document.getElementsByClassName(passportStyles.scrim)).toHaveLength(1)
  })

  it('openPassport opens on the tab it is given', async () => {
    receiveProfile('0xabc', RICH)
    await renderWithSession(<PopupHost />)
    act(() => {
      openPassport('0xabc', 'badges')
    })
    expect(screen.getByRole('tab', { name: 'BADGES' }).getAttribute('aria-selected')).toBe('true')
    expect(screen.getByRole('tab', { name: 'OVERVIEW' }).getAttribute('aria-selected')).toBe('false')
  })
})

describe('Jump In from a passport photo', () => {
  afterEach(() => setPublicReelFetcher(null))

  it.each([
    ['closes the photo and the passport when the travel is sent', 'sent', 1],
    ['leaves the photo and the passport open when the travel is refused', 'refused', 0]
  ] as const)('%s', async (_name, outcome, closes) => {
    receiveProfile('0xabc', RICH)
    setPublicReelFetcher(async () => ({ ok: true, photos: [{ id: 'p0', url: 'https://img/0.jpg', thumbnailUrl: 'https://img/0_t.jpg', dateTime: '1707000000', isPublic: true }], total: 1, max: 500 }))
    const onClose = vi.fn()
    const s = await renderWithSession(
      <>
        <Passport userId="0xabc" initialTab="photos" onClose={onClose} />
        <PopupHost />
      </>,
      (session) => {
        session.gallery.metas = { p0: { sceneName: 'Genesis Plaza', x: -9, y: 14 } }
        session.map.teleportToPlace = vi.fn(() => outcome)
      }
    )
    const tile = await screen.findByRole('button', { name: 'Open photo' })
    fireEvent.load(tile.querySelector('img') as HTMLImageElement)
    await userEvent.click(tile)
    await userEvent.click(screen.getByRole('button', { name: /Jump In/ }))
    expect(s.map.teleportToPlace).toHaveBeenCalledWith(-9, 14)
    expect(onClose).toHaveBeenCalledTimes(closes)
    expect(screen.queryAllByRole('dialog', { name: 'Photo' })).toHaveLength(1 - closes)
  })
})

// The node's social butterfly badge counts the other players' passports opened; one's own is
// reported apart.
describe('Passport analytics', () => {
  const ME: Profile = { ...RICH, address: '0xme', name: 'Me' }
  const opened = (from: number): unknown[] =>
    pending()
      .slice(from)
      .filter((e) => e.event === 'passport_opened' || e.event === 'profile_opened')
      .map((e) => [e.event, e.properties.receiver_id])
  const signedIn = (s: EngineSession): void => {
    s.profile = fakeProfileState({ data: ME })
  }

  it('reports passport_opened with the receiver for another player', async () => {
    receiveProfile('0xabc', RICH)
    const from = pending().length
    await renderWithSession(<Passport userId="0xabc" onClose={vi.fn()} />, signedIn)
    expect(opened(from)).toEqual([['passport_opened', '0xabc']])
  })

  it('reports profile_opened, not passport_opened, for your own', async () => {
    receiveProfile('0xme', ME)
    const from = pending().length
    await renderWithSession(<Passport userId="0xme" onClose={vi.fn()} />, signedIn)
    expect(opened(from)).toEqual([['profile_opened', '0xme']])
  })

  it('waits for your own profile, so your own passport opened early is still profile_opened', async () => {
    receiveProfile('0xme', ME)
    const from = pending().length
    const s = fakeSession()
    const view = await renderSettled(
      <SessionProvider value={s}>
        <Passport userId="0xme" onClose={vi.fn()} />
      </SessionProvider>
    )
    expect(opened(from)).toEqual([])
    const loaded = { ...s, profile: fakeProfileState({ data: ME }) }
    await act(async () => {
      view.rerender(
        <SessionProvider value={loaded}>
          <Passport userId="0xme" onClose={vi.fn()} />
        </SessionProvider>
      )
    })
    expect(opened(from)).toEqual([['profile_opened', '0xme']])
  })

  it('waits for your own profile before reporting another player\'s passport opened early', async () => {
    receiveProfile('0xabc', RICH)
    const from = pending().length
    const s = fakeSession()
    const view = await renderSettled(
      <SessionProvider value={s}>
        <Passport userId="0xabc" onClose={vi.fn()} />
      </SessionProvider>
    )
    expect(opened(from)).toEqual([])
    const loaded = { ...s, profile: fakeProfileState({ data: ME }) }
    await act(async () => {
      view.rerender(
        <SessionProvider value={loaded}>
          <Passport userId="0xabc" onClose={vi.fn()} />
        </SessionProvider>
      )
    })
    expect(opened(from)).toEqual([['passport_opened', '0xabc']])
  })

  it('reports the same player once when the address changes case', async () => {
    receiveProfile('0xabc', RICH)
    const from = pending().length
    const s = fakeSession()
    signedIn(s)
    const view = await renderSettled(
      <SessionProvider value={s}>
        <Passport userId="0xabc" onClose={vi.fn()} />
      </SessionProvider>
    )
    await act(async () => {
      view.rerender(
        <SessionProvider value={s}>
          <Passport userId="0xABC" onClose={vi.fn()} />
        </SessionProvider>
      )
    })
    expect(opened(from)).toEqual([['passport_opened', '0xabc']])
  })
})

describe('Passport block & report', () => {
  it('blocks after the confirmation, through the friends action', async () => {
    receiveProfile('0xabc', RICH)
    const s = await renderWithSession(<PopupHost />)
    act(() => {
      openPassport('0xabc')
    })
    await userEvent.click(screen.getByRole('button', { name: 'More options' }))
    await userEvent.click(screen.getByRole('menuitem', { name: 'Block' }))
    await userEvent.click(screen.getByRole('button', { name: 'BLOCK' }))
    expect(s.friends.act).toHaveBeenCalledWith('block', '0xabc')
  })

  it('reads blocked-by from the session: no Chat or Call for a user who blocked you', async () => {
    receiveProfile('0xabc', RICH)
    await renderWithSession(<Passport userId="0xabc" onClose={vi.fn()} />, (s) => {
      s.friends.blockedBy = ['0xabc']
    })
    expect(screen.queryByRole('button', { name: 'Chat' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Call' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'ADD FRIEND' })).toBeNull()
  })

  it('shows Chat and ADD FRIEND for anyone else', async () => {
    receiveProfile('0xabc', RICH)
    await renderWithSession(<Passport userId="0xabc" onClose={vi.fn()} />)
    expect(screen.getByRole('button', { name: 'Chat' })).toBeTruthy()
    expect(screen.getByRole('button', { name: 'ADD FRIEND' })).toBeTruthy()
  })
})

// The passport is the HUD's one popup that can hold unsaved work, so it is where the popup layer's
// close guard is exercised: a stray backdrop click is refused outright, while the deliberate paths
// (its ×, and the engine-resolved Cancel action) ask the same question.
describe('closing a passport with unsaved edits', () => {
  const openSelfPassport = async (): Promise<void> => {
    receiveProfile('0xme', { ...RICH, address: '0xme', name: 'Me' })
    await renderWithSession(<PopupHost />, (s) => {
      s.profile = fakeProfileState({ data: { ...RICH, address: '0xme', name: 'Me' } })
    })
    act(() => {
      openPassport('0xme')
    })
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.type(screen.getByLabelText('About me'), '!')
  }

  const backdrop = (): HTMLElement => document.querySelector('[class*="backdrop"]') as HTMLElement

  it('refuses a stray backdrop click outright — no dialog, nothing lost', async () => {
    await openSelfPassport()
    fireEvent.click(backdrop())
    expect(screen.queryByText('Discard changes?')).toBeNull()
    expect(screen.getByLabelText('About me')).toBeTruthy()
  })

  it('keeps its × while editing, and the × asks before it bins the edit', async () => {
    await openSelfPassport()
    await userEvent.click(screen.getByRole('button', { name: 'Close' }))
    expect(await screen.findByText('Discard changes?')).toBeTruthy()
    await userEvent.click(screen.getByRole('button', { name: 'Keep editing' }))
    expect(screen.getByLabelText('About me')).toBeTruthy()
  })

  it('asks on the Cancel action too — Escape must not be the one path that bins an edit', async () => {
    await openSelfPassport()
    await act(async () => closeTopPopup())
    expect(await screen.findByText('Discard changes?')).toBeTruthy()

    // Escape ON the confirm resolves it as dismissed, which is the non-destructive answer.
    await act(async () => closeTopPopup())
    expect(screen.queryByText('Discard changes?')).toBeNull()
    expect(screen.getByLabelText('About me')).toBeTruthy()
  })

  it('asks before VIEW throws the edits away, and opens the Shop on the item only on Discard', async () => {
    const urn = 'urn:decentraland:matic:collections-v2:0xc0ffee0000000000000000000000000000000000:3'
    const tiara = { urn, name: 'Neon Tiara', rarity: 'legendary', category: 'tiara', equipped: true, shopUrl: 'https://decentraland.org/shop/item/0xc0ffee/3' }
    const me = { ...RICH, address: '0xme', name: 'Me', equippedWearables: [tiara] } as Profile
    receiveProfile('0xme', me)
    const openItem = vi.fn()
    await renderWithSession(<PopupHost />, (s) => {
      s.profile = fakeProfileState({ data: me })
      s.shop = { ...s.shop, openItem }
    })
    act(() => {
      openPassport('0xme')
    })
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.type(screen.getByLabelText('About me'), '!')

    await userEvent.click(screen.getByRole('button', { name: 'View' }))
    expect(await screen.findByText('Discard changes?')).toBeTruthy()
    await userEvent.click(screen.getByRole('button', { name: 'Keep editing' }))
    expect(openItem).not.toHaveBeenCalled()
    expect(screen.getByLabelText('About me')).toBeTruthy()

    await userEvent.click(screen.getByRole('button', { name: 'View' }))
    await userEvent.click(await screen.findByRole('button', { name: 'Discard' }))
    expect(openItem).toHaveBeenCalledWith(urn, 'wearable')
    expect(screen.queryByLabelText('About me')).toBeNull()
    // the close went through without asking a second time
    expect(screen.queryByText('Discard changes?')).toBeNull()
  })

  it("buys an item on sale over the passport, which stays until the purchase's Go to backpack, asked first with edits", async () => {
    const urn = 'urn:decentraland:matic:collections-v2:0xc0ffee0000000000000000000000000000000000:3'
    const tiara = { urn, name: 'Neon Tiara', rarity: 'legendary', category: 'tiara', equipped: true, shopUrl: 'https://decentraland.org/shop/item/0xc0ffee/3' }
    const me = { ...RICH, address: '0xme', name: 'Me', equippedWearables: [tiara] } as Profile
    receiveProfile('0xme', me)
    vi.stubGlobal('fetch', vi.fn(async () => Response.json({ data: [{ urn, isOnSale: true, priceCredits: 13 }] })))
    const openItem = vi.fn()
    let goToBackpack: (() => void) | undefined
    const buyItem = vi.fn(async (_urn: string, _input?: 'pointer' | 'keyboard', onBackpack?: () => void) => {
      goToBackpack = onBackpack
      return 'opened' as const
    })
    const s = await renderWithSession(<PopupHost />, (s) => {
      s.profile = fakeProfileState({ data: me })
      s.shop = { ...s.shop, openItem, buyItem }
    })
    act(() => {
      openPassport('0xme')
    })
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.type(screen.getByLabelText('About me'), '!')
    await userEvent.click(await screen.findByRole('button', { name: 'Buy' }))
    expect(buyItem).toHaveBeenCalledWith(urn, 'pointer', expect.any(Function), expect.any(AbortSignal))
    // the purchase opens over the passport: nothing asked, nothing closed, no Shop
    expect(screen.queryByText('Discard changes?')).toBeNull()
    expect(screen.getByLabelText('About me')).toBeTruthy()
    expect(openItem).not.toHaveBeenCalled()

    act(() => goToBackpack?.())
    expect(await screen.findByText('Discard changes?')).toBeTruthy()
    await userEvent.click(screen.getByRole('button', { name: 'Discard' }))
    expect(s.backpack.show).toHaveBeenCalledTimes(1)
    expect(screen.queryByLabelText('About me')).toBeNull()
    expect(openItem).not.toHaveBeenCalled()
  })

  it.each([
    ['the host would not open the purchase', 'unavailable', 1],
    ['another purchase holds the dialog', 'busy', 0]
  ] as const)('opens the item in the Shop from BUY when %s, and not otherwise', async (_, opening, opened) => {
    const urn = 'urn:decentraland:matic:collections-v2:0xc0ffee0000000000000000000000000000000000:3'
    const tiara = { urn, name: 'Neon Tiara', rarity: 'legendary', category: 'tiara', equipped: true, shopUrl: 'https://decentraland.org/shop/item/0xc0ffee/3' }
    const me = { ...RICH, address: '0xme', name: 'Me', equippedWearables: [tiara] } as Profile
    receiveProfile('0xme', me)
    vi.stubGlobal('fetch', vi.fn(async () => Response.json({ data: [{ urn, isOnSale: true, priceCredits: 13 }] })))
    const openItem = vi.fn()
    const buyItem = vi.fn(async () => opening)
    const s = await renderWithSession(<PopupHost />, (s) => {
      s.profile = fakeProfileState({ data: me })
      s.shop = { ...s.shop, openItem, buyItem }
    })
    act(() => {
      openPassport('0xme')
    })
    await userEvent.click(await screen.findByRole('button', { name: 'Buy' }))
    await act(async () => {})
    expect(openItem).toHaveBeenCalledTimes(opened)
    if (opened) expect(openItem).toHaveBeenCalledWith(urn, 'wearable')
    expect(s.backpack.show).not.toHaveBeenCalled()
  })

  it('lets the purchase it opened go as it closes', async () => {
    const urn = 'urn:decentraland:matic:collections-v2:0xc0ffee0000000000000000000000000000000000:3'
    const tiara = { urn, name: 'Neon Tiara', rarity: 'legendary', category: 'tiara', equipped: true, shopUrl: 'https://decentraland.org/shop/item/0xc0ffee/3' }
    const me = { ...RICH, address: '0xme', name: 'Me', equippedWearables: [tiara] } as Profile
    receiveProfile('0xme', me)
    vi.stubGlobal('fetch', vi.fn(async () => Response.json({ data: [{ urn, isOnSale: true, priceCredits: 13 }] })))
    let life: AbortSignal | undefined
    const buyItem = vi.fn(async (_urn: string, _input?: 'pointer' | 'keyboard', _onBackpack?: () => void, signal?: AbortSignal) => {
      life = signal
      return 'opened' as const
    })
    await renderWithSession(<PopupHost />, (s) => {
      s.profile = fakeProfileState({ data: me })
      s.shop = { ...s.shop, openItem: vi.fn(), buyItem }
    })
    act(() => {
      openPassport('0xme')
    })
    await userEvent.click(await screen.findByRole('button', { name: 'Buy' }))
    expect(life?.aborted).toBe(false)
    await act(async () => closeTopPopup())
    expect(life?.aborted).toBe(true)
  })

  it.each([
    ['the passport closed', () => closeTopPopup()],
    ['another popup opened over the passport', () => void openPopup(() => <p>Another passport</p>)]
  ])('opens no Shop when the host would not open the purchase after %s', async (_, meanwhile) => {
    const urn = 'urn:decentraland:matic:collections-v2:0xc0ffee0000000000000000000000000000000000:3'
    const tiara = { urn, name: 'Neon Tiara', rarity: 'legendary', category: 'tiara', equipped: true, shopUrl: 'https://decentraland.org/shop/item/0xc0ffee/3' }
    const me = { ...RICH, address: '0xme', name: 'Me', equippedWearables: [tiara] } as Profile
    receiveProfile('0xme', me)
    vi.stubGlobal('fetch', vi.fn(async () => Response.json({ data: [{ urn, isOnSale: true, priceCredits: 13 }] })))
    const openItem = vi.fn()
    let answer: (opening: 'unavailable') => void = () => {}
    const buyItem = vi.fn(() => new Promise<'unavailable'>((resolve) => (answer = resolve)))
    await renderWithSession(<PopupHost />, (s) => {
      s.profile = fakeProfileState({ data: me })
      s.shop = { ...s.shop, openItem, buyItem }
    })
    act(() => {
      openPassport('0xme')
    })
    await userEvent.click(await screen.findByRole('button', { name: 'Buy' }))
    await act(async () => meanwhile())
    await act(async () => answer('unavailable'))
    expect(openItem).not.toHaveBeenCalled()
  })

  it('keeps the draft and the passport when the host withdraws the Shop while the player is asked', async () => {
    const urn = 'urn:decentraland:matic:collections-v2:0xc0ffee0000000000000000000000000000000000:3'
    const tiara = { urn, name: 'Neon Tiara', rarity: 'legendary', category: 'tiara', equipped: true, shopUrl: 'https://decentraland.org/shop/item/0xc0ffee/3' }
    const me = { ...RICH, address: '0xme', name: 'Me', equippedWearables: [tiara] } as Profile
    receiveProfile('0xme', me)
    const openItem = vi.fn()
    const s = fakeSession()
    s.profile = fakeProfileState({ data: me })
    s.shop = { ...s.shop, openItem }
    const view = await renderSettled(<SessionProvider value={s}><PopupHost /></SessionProvider>)
    act(() => {
      openPassport('0xme')
    })
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.type(screen.getByLabelText('About me'), '!')
    await userEvent.click(screen.getByRole('button', { name: 'View' }))
    expect(await screen.findByText('Discard changes?')).toBeTruthy()
    // the scene editor takes the HUD: the host offers no opener any more
    view.rerender(<SessionProvider value={{ ...s, shop: { ...s.shop, openItem: undefined } }}><PopupHost /></SessionProvider>)
    await userEvent.click(screen.getByRole('button', { name: 'Discard' }))
    expect(openItem).not.toHaveBeenCalled()
    expect(screen.getByLabelText('About me')).toHaveValue(`${RICH.description ?? ''}!`)
  })

  it('closes the whole passport on Discard', async () => {
    await openSelfPassport()
    await act(async () => closeTopPopup())
    await userEvent.click(await screen.findByRole('button', { name: 'Discard' }))
    expect(screen.queryByLabelText('About me')).toBeNull()
  })

  it('closes without a word when nothing has been edited', async () => {
    receiveProfile('0xabc', RICH)
    await renderWithSession(<PopupHost />)
    act(() => {
      openPassport('0xabc')
    })
    await act(async () => closeTopPopup())
    expect(screen.queryByText('gm from the plaza')).toBeNull()
  })
})

// The name colour: own passport, claimed name only; previewed while open, deployed as it closes
// (unity-explorer PassportController), and dropped with the form on Discard.
describe('the name colour picker', () => {
  const ME: Profile = { ...RICH, address: '0xme', name: 'Me' }
  const openOwn = async (me: Profile = ME): Promise<EngineSession> => {
    receiveProfile('0xme', me)
    const s = await renderWithSession(<PopupHost />, (s) => {
      s.profile = fakeProfileState({ data: me })
    })
    act(() => {
      openPassport('0xme')
    })
    return s
  }
  const pickPreset = async (hex: string): Promise<void> => {
    // The popup stays open after a pick, so the button is pressed only to open it.
    if (screen.queryByRole('dialog', { name: 'Name color' }) == null) await userEvent.click(screen.getByRole('button', { name: 'Name color' }))
    await userEvent.click(screen.getByRole('radio', { name: hex }))
  }

  it('is offered on your own passport with a claimed name only', async () => {
    await openOwn({ ...ME, name: 'Me#abcd', hasClaimedName: false })
    expect(screen.queryByRole('button', { name: 'Name color' })).toBeNull()
    await act(async () => closeTopPopup())

    receiveProfile('0xabc', RICH)
    act(() => {
      openPassport('0xabc')
    })
    expect(screen.queryByRole('button', { name: 'Name color' })).toBeNull()
  })

  it('previews the pick on the name and deploys it once, as the passport closes', async () => {
    const s = await openOwn()
    await pickPreset('#ff4046')
    expect(screen.getByText('Me').style.getPropertyValue('--name-color')).toBe('#ff4046')
    await pickPreset('#40eaff')
    expect(s.profile.saveNameColor).not.toHaveBeenCalled()

    // Cancel closes the passport even with the picker open: popups are dispatched before leaf
    // cancel layers (lib/cancelLayers). The pick is kept, not lost.
    await act(async () => closeTopPopup())
    expect(screen.queryByRole('button', { name: 'Name color' })).toBeNull()
    expect(s.profile.saveNameColor).toHaveBeenCalledTimes(1)
    expect(s.profile.saveNameColor).toHaveBeenCalledWith({ r: 0x40 / 255, g: 0xea / 255, b: 1 })
  })

  it('deploys nothing when the colour picked is the one already saved', async () => {
    const s = await openOwn({ ...ME, nameColor: { r: 1, g: 0x40 / 255, b: 0x46 / 255 } })
    await pickPreset('#40eaff')
    await pickPreset('#ff4046')
    await act(async () => closeTopPopup())
    expect(s.profile.saveNameColor).not.toHaveBeenCalled()
  })

  it('deploys nothing when no colour was picked', async () => {
    const s = await openOwn()
    await act(async () => closeTopPopup())
    expect(s.profile.saveNameColor).not.toHaveBeenCalled()
  })

  it('drops the picked colour with the form edits on Discard', async () => {
    const s = await openOwn()
    await pickPreset('#ff4046')
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.type(screen.getByLabelText('About me'), '!')
    await act(async () => closeTopPopup())
    await userEvent.click(await screen.findByRole('button', { name: 'Discard' }))
    expect(screen.queryByLabelText('About me')).toBeNull()
    expect(s.profile.saveNameColor).not.toHaveBeenCalled()
  })
})
