import { afterEach, beforeEach, describe, it, expect, vi } from 'vitest'
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { ProfilePassport, type PassportAvatarSlot } from '../features/profile/ProfilePassport'
import type { Badge, Emote, GalleryPhoto, Profile, Wearable } from '@explorer-core/engine/protocol'
import { setPublicReelFetcher } from '../features/gallery/publicReels'
import type { PassportPhotoActions } from '../features/gallery/PassportPhotos'
import { PopupHost } from '../design'

afterEach(() => setPublicReelFetcher(null))

/** The catalogue's answer to the equipped items' sale lookup: these rows, or a failure. */
function stubSales(rows: Record<string, unknown>[] | 'fail' = []): ReturnType<typeof vi.fn> {
  const fetchMock = vi.fn(async (_input: RequestInfo | URL) => (rows === 'fail' ? new Response('down', { status: 503 }) : Response.json({ data: rows })))
  vi.stubGlobal('fetch', fetchMock)
  return fetchMock
}
// Nothing is on sale unless a test says so, and no test reaches the network.
beforeEach(() => {
  stubSales()
})
afterEach(() => vi.unstubAllGlobals())

const profile: Profile = {
  address: '0xkurd000000000000000000000000000000006b635',
  name: 'kurd',
  picture: 'k.png',
  hasClaimedName: true,
  isGuest: false,
  description: 'old gamer in dcl',
  links: [{ title: 'x account', url: 'https://x.com/kurd' }],
  badges: [
    { id: 'festive', name: 'Festive Trail', description: 'Followed the trail', image: 'https://x/festive.png', unlockedAt: Date.UTC(2024, 11, 4, 14, 16, 34) },
    {
      id: 'traveler',
      name: 'Traveler',
      description: 'Scenes explored',
      tier: 'Starter',
      unlockedAt: Date.UTC(2024, 10, 15, 12),
      progress: { done: 5, target: 50 },
      tiers: [
        { id: 'traveler-starter', name: 'Starter', description: '1 scene explored', unlockedAt: Date.UTC(2024, 10, 15, 12) },
        { id: 'traveler-bronze', name: 'Bronze', description: '50 scenes explored' }
      ]
    },
    { id: 'voyager', name: 'Vertical Voyager', description: 'Reached 500m', image: 'https://x/voyager.png', locked: true }
  ],
  info: { gender: 'Male', realName: 'mohammad', language: 'Persian' }
}

describe('profile passport', () => {
  it('renders the overview: name, about, fields, links', () => {
    render(<ProfilePassport profile={profile} onClose={vi.fn()} />)
    expect(screen.getByText('kurd')).toBeInTheDocument()
    expect(screen.getByText('old gamer in dcl')).toBeInTheDocument()
    expect(screen.getByText('mohammad')).toBeInTheDocument() // Real Name field value
    expect(screen.getByRole('link', { name: /x account/i })).toHaveAttribute('href', 'https://x.com/kurd')
  })

  it('shows up to three mutual friends and then how many there are, on another user only', () => {
    const mutuals = ['Ana', 'Bo', 'Cy', 'Di'].map((name, i) => ({ address: `0x${i}`, name }))
    const { rerender } = render(<ProfilePassport profile={profile} mutuals={mutuals} onClose={vi.fn()} />)
    const count = screen.getByText('4')
    const row = count.parentElement!.parentElement as HTMLElement
    const [faces, label] = Array.from(row.children)
    expect(Array.from(faces!.children).map((el) => el.textContent)).toEqual(['A', 'B', 'C'])
    expect(label).toHaveTextContent('4 Mutual')
    expect(count.className).toMatch(/count/)
    rerender(<ProfilePassport profile={profile} mutuals={[]} onClose={vi.fn()} />)
    expect(screen.queryByText(/Mutual/)).toBeNull()
    rerender(<ProfilePassport profile={profile} mutuals={mutuals} isSelf onClose={vi.fn()} />)
    expect(screen.queryByText(/Mutual/)).toBeNull()
  })

  it('shows how many friends the player has before the friends you share, the number in semibold', () => {
    const mutuals = ['Ana', 'Bo'].map((name, i) => ({ address: `0x${i}`, name }))
    render(<ProfilePassport profile={profile} mutuals={mutuals} friendCount={34} onClose={vi.fn()} />)
    const number = screen.getByText('34')
    expect(number.className).toMatch(/friendCountNumber/)
    expect(number.parentElement).toHaveTextContent('34 Friends')
    const row = number.parentElement!.parentElement as HTMLElement
    expect(row.className).toMatch(/friendsRow/)
    expect(Array.from(row.children).map((el) => el.textContent)).toEqual(['34 Friends', expect.stringMatching(/2 Mutual$/)])
  })

  it.each([
    [0, '0 Friends'],
    [1, '1 Friend'],
    [1234, '1,234 Friends']
  ])('writes a count of %i as "%s"', (friendCount, text) => {
    const { container } = render(<ProfilePassport profile={profile} friendCount={friendCount} onClose={vi.fn()} />)
    expect(container.querySelector('[class*="friendsRow"]')?.textContent).toBe(text)
  })

  it('shows no friend count while the service has not told one, and draws no empty row', () => {
    const { container, rerender } = render(<ProfilePassport profile={profile} onClose={vi.fn()} />)
    expect(screen.queryByText(/Friends?$/)).toBeNull()
    expect(container.querySelector('[class*="friendsRow"]')).toBeNull()
    rerender(<ProfilePassport profile={profile} mutuals={[]} onClose={vi.fn()} />)
    expect(container.querySelector('[class*="friendsRow"]')).toBeNull()
  })

  it('shows your own friend count on your own passport, without mutual friends', () => {
    const mutuals = [{ address: '0x1', name: 'Ana' }]
    render(<ProfilePassport profile={profile} isSelf mutuals={mutuals} friendCount={7} onClose={vi.fn()} />)
    expect(screen.getByText('7').parentElement).toHaveTextContent('7 Friends')
    expect(screen.queryByText(/Mutual/)).toBeNull()
  })

  it('shortens the wallet to five and five characters and says what each copy button copied', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText } })
    render(<ProfilePassport profile={profile} onClose={vi.fn()} />)
    expect(screen.getByText('0xkur...6b635')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'Copy name' }))
    expect(writeText).toHaveBeenLastCalledWith('kurd')
    // the notice beside the button, and the same words for assistive technology
    const copyName = screen.getByRole('button', { name: 'Copy name' })
    expect(await within(copyName.parentElement as HTMLElement).findAllByText('Name copied!')).toHaveLength(2)
    expect(within(copyName.parentElement as HTMLElement).getByRole('status')).toHaveTextContent('Name copied!')
    fireEvent.click(screen.getByRole('button', { name: 'Copy address' }))
    expect(writeText).toHaveBeenLastCalledWith(profile.address)
    expect(await screen.findAllByText('User ID copied!')).toHaveLength(2)
    vi.unstubAllGlobals()
  })

  it('shows the #tag of an unclaimed name only, and copies the name with it', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText } })
    const { rerender } = render(<ProfilePassport profile={{ ...profile, name: 'kurd#b635', hasClaimedName: false }} onClose={vi.fn()} />)
    expect(screen.getByText('#b635')).toBeInTheDocument()
    expect(screen.queryByLabelText('verified')).toBeNull()
    // The button says it copied once the clipboard has answered.
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Copy name' }))
    })
    expect(writeText).toHaveBeenLastCalledWith('kurd#b635')
    rerender(<ProfilePassport profile={profile} onClose={vi.fn()} />)
    expect(screen.queryByText(/^#/)).toBeNull()
    expect(screen.getByLabelText('verified')).toBeInTheDocument()
    vi.unstubAllGlobals()
  })

  it('marks an official wallet with the logo alone, named DCL Foundation', () => {
    const { rerender } = render(<ProfilePassport profile={profile} onClose={vi.fn()} />)
    expect(screen.queryByRole('img', { name: 'DCL Foundation' })).toBeNull()
    rerender(<ProfilePassport profile={{ ...profile, official: true }} onClose={vi.fn()} />)
    const mark = screen.getByRole('img', { name: 'DCL Foundation' })
    expect(mark.textContent).toBe('')
    expect(mark.querySelector('svg')).not.toBeNull()
  })

  it('orders the header actions: friendship, Call, Chat, Jump to Location, the menu, Close', () => {
    render(<ProfilePassport profile={profile} relationship="friend" onMessage={vi.fn()} onCall={vi.fn()} onJump={vi.fn()} onReport={vi.fn()} onClose={vi.fn()} />)
    const actions = screen.getByRole('button', { name: 'Close' }).parentElement as HTMLElement
    expect(within(actions).getAllByRole('button').map((b) => b.getAttribute('aria-label') ?? b.textContent)).toEqual([
      'FRIEND REMOVE FRIEND',
      'Call',
      'Chat',
      'Jump to Location',
      'More options',
      'Close'
    ])
  })

  it('closes with the cover button that keeps its look at every window width', () => {
    render(<ProfilePassport profile={profile} onClose={vi.fn()} />)
    const close = screen.getByRole('button', { name: 'Close' })
    expect(close).toHaveAttribute('data-variant', 'filled')
    expect(close).toHaveAttribute('data-appearance', 'cover')
  })

  it('starts the options menu with the user, when it has anything to offer', async () => {
    const { rerender } = render(<ProfilePassport profile={profile} onReport={vi.fn()} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'More options' }))
    const menu = screen.getByRole('menu')
    expect(within(menu).getByText('kurd')).toBeInTheDocument()
    expect(menu.firstElementChild).toContainElement(within(menu).getByText('kurd'))
    rerender(<ProfilePassport profile={profile} onClose={vi.fn()} />)
    expect(screen.queryByRole('button', { name: 'More options' })).toBeNull()
  })

  it("draws the user's picture with no online dot, as unity-explorer's passport does", () => {
    render(<ProfilePassport profile={profile} onClose={vi.fn()} />)
    const picture = screen.getAllByRole('img', { name: 'kurd' })[0]
    expect(picture.parentElement?.querySelector('[class*="hudDot"]')).toBeNull()
  })

  describe('when its host gives it the live avatar', () => {
    const slot = vi.fn((given: PassportAvatarSlot) => <div data-testid="live-avatar" data-background={given.background} data-wave={String(given.wave)} />)
    afterEach(() => slot.mockClear())

    it("should show it in the column in the picture's place, over the background of the tab on show", async () => {
      setPublicReelFetcher(async () => ({ ok: true, photos: [], total: 0, max: 500 }))
      render(<ProfilePassport profile={{ ...profile, bodyImage: 'https://x/body.png' }} avatar={slot} onClose={vi.fn()} />)
      expect(screen.getByTestId('live-avatar')).toHaveAttribute('data-background', 'overview')
      expect(screen.queryByRole('img', { name: 'kurd' })).toBeNull()
      await userEvent.click(screen.getByRole('tab', { name: 'PHOTOS' }))
      expect(screen.getByTestId('live-avatar')).toHaveAttribute('data-background', 'photos')
    })

    it('should hand it the picture to show when it cannot be drawn', () => {
      render(<ProfilePassport profile={{ ...profile, bodyImage: 'https://x/body.png' }} avatar={slot} onClose={vi.fn()} />)
      const { container } = render(<>{slot.mock.calls[0][0].picture}</>)
      expect(container.querySelector('img')).toHaveAttribute('src', 'https://x/body.png')
    })

    it('should hide it on the Badges tab, and not have it wave when it comes back', async () => {
      render(<ProfilePassport profile={{ ...profile, badges: [] }} avatar={slot} onClose={vi.fn()} />)
      expect(screen.getByTestId('live-avatar')).toHaveAttribute('data-wave', 'true')
      await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
      expect(screen.queryByTestId('live-avatar')).toBeNull()
      await userEvent.click(screen.getByRole('tab', { name: 'OVERVIEW' }))
      expect(screen.getByTestId('live-avatar')).toHaveAttribute('data-wave', 'false')
    })

    it('should open the panel background over the column only while the avatar says it is drawn', () => {
      const { container } = render(<ProfilePassport profile={profile} avatar={slot} onClose={vi.fn()} />)
      const panel = container.querySelector('[data-passport-panel]')
      expect(panel).not.toHaveAttribute('data-live-avatar')
      act(() => slot.mock.calls[0][0].onLive(true))
      expect(panel).toHaveAttribute('data-live-avatar')
      act(() => slot.mock.calls[0][0].onLive(false))
      expect(panel).not.toHaveAttribute('data-live-avatar')
    })

    it('should wait with a spinner while the avatar is not known yet', () => {
      const { container } = render(<ProfilePassport profile={profile} avatarPending onClose={vi.fn()} />)
      expect(within(container.querySelector<HTMLElement>('[data-passport-avatar]')!).getByRole('status')).toBeInTheDocument()
      expect(screen.queryByRole('img', { name: 'kurd' })).toBeNull()
    })
  })

  it.each([
    ['none', 'ADD FRIEND', 'onAddFriend'],
    ['friend', 'FRIEND', 'onUnfriend'],
    ['requested', 'REQUEST SENT', 'onCancelRequest'],
    ['incoming', 'ACCEPT FRIEND', 'onAcceptRequest'],
    ['blocked', 'BLOCKED', 'onUnblock']
  ] as const)('the friendship button for %s reads %s and calls %s', async (relationship, label, handler) => {
    const fn = vi.fn()
    render(<ProfilePassport profile={profile} relationship={relationship} {...{ [handler]: fn }} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: new RegExp(`^${label}`) }))
    expect(fn).toHaveBeenCalledWith(profile.address)
  })

  it('offers Block and Report in the options menu, and calls each with the address', async () => {
    const onBlock = vi.fn()
    const onReport = vi.fn()
    render(<ProfilePassport profile={profile} onBlock={onBlock} onReport={onReport} onClose={vi.fn()} />)
    expect(screen.queryByRole('menu')).toBeNull()
    // A menu button, not a toggle: aria-expanded and aria-haspopup, never aria-pressed.
    expect(screen.getByRole('button', { name: 'More options' })).not.toHaveAttribute('aria-pressed')
    await userEvent.click(screen.getByRole('button', { name: 'More options' }))
    await userEvent.click(screen.getByRole('menuitem', { name: 'Block' }))
    expect(onBlock).toHaveBeenCalledWith(profile.address)
    expect(screen.queryByRole('menu')).toBeNull() // picking an item closes the menu
    await userEvent.click(screen.getByRole('button', { name: 'More options' }))
    await userEvent.click(screen.getByRole('menuitem', { name: 'Report' }))
    expect(onReport).toHaveBeenCalledWith(profile.address)
  })

  it('leaves Block out of the menu for a user you already blocked', async () => {
    render(<ProfilePassport profile={profile} relationship="blocked" onBlock={vi.fn()} onReport={vi.fn()} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'More options' }))
    expect(screen.queryByRole('menuitem', { name: 'Block' })).toBeNull()
    expect(screen.getByRole('menuitem', { name: 'Report' })).toBeInTheDocument()
  })

  it('has no options menu on your own passport', () => {
    render(<ProfilePassport profile={profile} isSelf onBlock={vi.fn()} onReport={vi.fn()} onClose={vi.fn()} />)
    expect(screen.queryByRole('button', { name: 'More options' })).toBeNull()
  })

  it.each([
    ['requested', 'REQUEST SENT', 'CANCEL REQUEST'],
    ['friend', 'FRIEND', 'REMOVE FRIEND'],
    ['blocked', 'BLOCKED', 'UNBLOCK']
  ] as const)('the friendship button for %s reads %s and offers %s on hover', (relationship, idle, hover) => {
    render(<ProfilePassport profile={profile} relationship={relationship} onClose={vi.fn()} />)
    const button = screen.getByRole('button', { name: new RegExp(`^${idle}`) })
    expect(within(button).getByText(idle)).toBeInTheDocument()
    expect(within(button).getByText(hover)).toBeInTheDocument()
  })

  it('offers no Chat or Call for a user you blocked', () => {
    render(<ProfilePassport profile={profile} relationship="blocked" onMessage={vi.fn()} onCall={vi.fn()} onUnblock={vi.fn()} onClose={vi.fn()} />)
    expect(screen.queryByRole('button', { name: 'Chat' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Call' })).toBeNull()
  })

  it('offers no Chat, Call or friendship button when the user blocked you, but keeps Block and Report', async () => {
    render(<ProfilePassport profile={profile} blockedBy onMessage={vi.fn()} onCall={vi.fn()} onAddFriend={vi.fn()} onBlock={vi.fn()} onReport={vi.fn()} onClose={vi.fn()} />)
    expect(screen.queryByRole('button', { name: 'Chat' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Call' })).toBeNull()
    expect(screen.queryByRole('button', { name: /FRIEND/ })).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'More options' }))
    expect(screen.getByRole('menuitem', { name: 'Block' })).toBeInTheDocument()
    expect(screen.getByRole('menuitem', { name: 'Report' })).toBeInTheDocument()
  })

  it('still offers UNBLOCK when you blocked a user who also blocked you', () => {
    render(<ProfilePassport profile={profile} relationship="blocked" blockedBy onUnblock={vi.fn()} onClose={vi.fn()} />)
    expect(screen.getByRole('button', { name: /UNBLOCK$/ })).toBeInTheDocument()
  })

  it('hides the friend action on your own passport (isSelf)', () => {
    render(<ProfilePassport profile={profile} isSelf onClose={vi.fn()} />)
    expect(screen.queryByRole('button', { name: /FRIEND/i })).toBeNull()
  })

  it('uses the full-body snapshot as the avatar when present', () => {
    render(<ProfilePassport profile={{ ...profile, bodyImage: 'https://x/body.png' }} onClose={vi.fn()} />)
    expect(screen.getAllByRole('img').some((i) => i.getAttribute('src') === 'https://x/body.png')).toBe(true)
  })

  // The failure store behind the HUD's pictures is module state shared by URL: each test uses its own URLs.
  describe('when the full-body snapshot fails to load', () => {
    class FakeImage {
      static probes: FakeImage[] = []
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      set src(_: string) {
        FakeImage.probes.push(this)
      }
    }
    const column = (container: HTMLElement): HTMLElement => container.querySelector('[data-passport-avatar]') as HTMLElement
    const bodyIn = (root: HTMLElement, src: string): HTMLImageElement | null => root.querySelector(`img[src="${src}"]`)

    it("should fall back to the user's 2D picture", () => {
      const { container } = render(<ProfilePassport profile={{ ...profile, picture: 'https://x/face-a.png', bodyImage: 'https://x/body-a.png' }} onClose={vi.fn()} />)
      fireEvent.error(bodyIn(column(container), 'https://x/body-a.png')!)
      expect(bodyIn(column(container), 'https://x/body-a.png')).toBeNull()
      expect(within(column(container)).getByRole('img', { name: 'kurd' })).toHaveAttribute('src', 'https://x/face-a.png')
    })

    it('should show the initial when the 2D picture fails too', () => {
      const { container } = render(<ProfilePassport profile={{ ...profile, picture: 'https://x/face-b.png', bodyImage: 'https://x/body-b.png' }} onClose={vi.fn()} />)
      fireEvent.error(bodyIn(column(container), 'https://x/body-b.png')!)
      fireEvent.error(bodyIn(column(container), 'https://x/face-b.png')!)
      expect(column(container).querySelector('img')).toBeNull()
      expect(column(container)).toHaveTextContent('K')
    })

    it('should show the 2D picture for an empty snapshot URL', () => {
      const { container } = render(<ProfilePassport profile={{ ...profile, picture: 'https://x/face-c.png', bodyImage: '' }} onClose={vi.fn()} />)
      expect(within(column(container)).getByRole('img', { name: 'kurd' })).toHaveAttribute('src', 'https://x/face-c.png')
    })

    it('should put the snapshot back once a retry loads it', () => {
      vi.useFakeTimers()
      vi.stubGlobal('Image', FakeImage)
      try {
        FakeImage.probes = []
        const { container } = render(<ProfilePassport profile={{ ...profile, picture: 'https://x/face-d.png', bodyImage: 'https://x/body-d.png' }} onClose={vi.fn()} />)
        fireEvent.error(bodyIn(column(container), 'https://x/body-d.png')!)
        expect(bodyIn(column(container), 'https://x/body-d.png')).toBeNull()
        act(() => vi.advanceTimersByTime(60_000))
        act(() => FakeImage.probes.shift()?.onload?.())
        expect(bodyIn(column(container), 'https://x/body-d.png')).not.toBeNull()
      } finally {
        vi.unstubAllGlobals()
        vi.useRealTimers()
      }
    })
  })

  it('close button closes', async () => {
    const onClose = vi.fn()
    render(<ProfilePassport profile={profile} onClose={onClose} />)
    await userEvent.click(screen.getByRole('button', { name: 'Close' }))
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('writes a birth date day first, and leaves text that is not a date as it is', () => {
    const { rerender } = render(<ProfilePassport profile={{ ...profile, info: { birthdate: '1991-11-26' } }} onClose={vi.fn()} />)
    expect(screen.getByText('26/11/1991')).toBeInTheDocument()
    rerender(<ProfilePassport profile={{ ...profile, info: { birthdate: 'last century' } }} onClose={vi.fn()} />)
    expect(screen.getByText('last century')).toBeInTheDocument()
  })

  it('the Overview row shows unlocked badges only', () => {
    render(<ProfilePassport profile={profile} onClose={vi.fn()} />)
    expect(screen.getByAltText('Festive Trail')).toBeInTheDocument()
    expect(screen.queryByAltText('Vertical Voyager')).not.toBeInTheDocument()
  })

  it('the Overview row shows the latest badges first, whatever the order of the list', () => {
    const listed = [
      { id: 'old', name: 'Old', description: '', image: 'https://x/old.png', unlockedAt: Date.UTC(2023, 0, 1) },
      { id: 'new', name: 'New', description: '', image: 'https://x/new.png', unlockedAt: Date.UTC(2026, 0, 1) },
      { id: 'mid', name: 'Mid', description: '', image: 'https://x/mid.png', unlockedAt: Date.UTC(2025, 0, 1) }
    ]
    render(<ProfilePassport profile={{ ...profile, badges: listed }} onClose={vi.fn()} />)
    const row = screen.getByAltText('Old').closest('[class*="badgeRow"]')!
    expect(Array.from(row.querySelectorAll('img')).map((img) => img.alt)).toEqual(['New', 'Mid', 'Old'])
  })

  it('the Overview row stops at nine badges', () => {
    const many = Array.from({ length: 11 }, (_, i) => ({ id: `b${i}`, name: `Badge ${i}`, description: '', image: `https://x/b${i}.png`, unlockedAt: 1 }))
    render(<ProfilePassport profile={{ ...profile, badges: many }} onClose={vi.fn()} />)
    expect(screen.getByAltText('Badge 8')).toBeInTheDocument()
    expect(screen.queryByAltText('Badge 9')).not.toBeInTheDocument()
  })

  it('the read-only field grid has its own class, apart from the edit form\'s grid', () => {
    render(<ProfilePassport profile={profile} onClose={vi.fn()} />)
    const grid = screen.getByText('Gender').closest('div')!.parentElement!
    expect(grid.className).toMatch(/infoGrid/)
    expect(grid.className).not.toMatch(/_fields_/)
  })

  it('an About field shows its mark, and a link is the outlined button with its title as written between two marks', () => {
    render(<ProfilePassport profile={{ ...profile, info: { country: 'Argentina' }, links: [{ title: 'My Site', url: 'https://example.com' }] }} onClose={vi.fn()} />)
    expect(screen.getByText('Country').querySelector('svg')).not.toBeNull()
    const link = screen.getByRole('link', { name: 'My Site' })
    expect(link).toHaveAttribute('data-variant', 'outline')
    expect(link).toHaveAttribute('data-size', 'md')
    expect(link).toHaveAttribute('data-label-style', 'plain')
    expect(link).toHaveAttribute('target', '_blank')
    expect(link.getAttribute('rel')).toMatch(/noreferrer/)
    expect(link.querySelectorAll('svg')).toHaveLength(2)
  })

  describe('the dot before the name', () => {
    it.each([
      ['online', 'Online'],
      ['away', 'Away']
    ] as const)('says a player is %s, first in the name row', (presence, name) => {
      render(<ProfilePassport profile={profile} presence={presence} onClose={vi.fn()} />)
      const dot = screen.getByRole('img', { name })
      expect(dot).toHaveAttribute('data-variant', 'name')
      expect(dot.parentElement!.firstElementChild).toBe(dot)
      expect(dot.parentElement).toHaveTextContent('kurd')
    })

    it('is not drawn when the presence is not known', () => {
      render(<ProfilePassport profile={profile} onClose={vi.fn()} />)
      expect(screen.queryByRole('img', { name: /Online|Away/ })).toBeNull()
    })
  })

  describe('Badges tab', () => {
    const open = async (isSelf = false) => {
      render(<ProfilePassport profile={profile} isSelf={isSelf} onClose={vi.fn()} />)
      await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
    }

    it('lists every badge as a card with its unlock month, a dash while locked', async () => {
      await open()
      const cards = screen.getAllByRole('button').filter((b) => b.hasAttribute('aria-pressed'))
      // a tiered badge is named with the tier reached
      expect(cards.map((c) => c.textContent)).toEqual(['Festive TrailDec. 2024', 'Traveler StarterNov. 2024', 'Vertical Voyager—'])
      expect(screen.getByText('Dec. 2024')).toHaveAttribute('dateTime', '2024-12-04T14:16:34.000Z')
    })

    it('opens on the first badge and shows the picked one in place of the avatar', async () => {
      await open()
      expect(screen.getByRole('heading', { name: 'Festive Trail' })).toBeInTheDocument()
      expect(screen.getByText('Unlocked: Dec. 2024')).toBeInTheDocument()
      expect(screen.getByText('Followed the trail')).toBeInTheDocument()
      await userEvent.click(screen.getByRole('button', { name: /^Vertical Voyager/ }))
      expect(screen.getByRole('heading', { name: 'Vertical Voyager' })).toBeInTheDocument()
      expect(screen.getByText('Locked')).toBeInTheDocument()
    })

    it("a tiered badge opens on its latest tier; someone else's passport lists only reached tiers", async () => {
      await open()
      await userEvent.click(screen.getByRole('button', { name: /^Traveler/ }))
      expect(screen.getByRole('heading', { name: 'Traveler Starter' })).toBeInTheDocument()
      expect(screen.getByText('1 scene explored')).toBeInTheDocument()
      expect(screen.getByRole('button', { name: 'Traveler Starter' })).toBeInTheDocument()
      expect(screen.queryByRole('button', { name: 'Traveler Bronze' })).not.toBeInTheDocument()
      expect(screen.queryByText(/NEXT TIER/)).not.toBeInTheDocument()
      expect(screen.queryByRole('progressbar')).not.toBeInTheDocument()
    })

    it('your own passport shows every tier, the next one to reach, and the progress toward it', async () => {
      await open(true)
      await userEvent.click(screen.getByRole('button', { name: /^Traveler/ }))
      await userEvent.click(screen.getByRole('button', { name: 'Traveler Bronze' }))
      expect(screen.getByRole('heading', { name: 'Traveler Bronze' })).toBeInTheDocument()
      expect(screen.getByText('Locked')).toBeInTheDocument()
      expect(screen.getByText('50 scenes explored', { selector: 'p' })).toBeInTheDocument()
      expect(screen.getByText('Bronze', { selector: 'span' }).parentElement).toHaveTextContent('NEXT TIER: Bronze')
      // Past the first step, the card names what its bar counts toward.
      expect(screen.getByText('NEXT TIER')).toBeInTheDocument()
      // The card carries the bar alone; the detail adds the count.
      expect(screen.getAllByText('5/50')).toHaveLength(1)
      expect(screen.getAllByRole('progressbar')).toHaveLength(2)
    })
  })

  describe('Badges tab, by category', () => {
    const badge = (id: string, name: string, category: string | undefined, more: Partial<Badge> = {}): Badge => ({ id, name, description: `${name} described`, image: `https://x/${id}.png`, category, ...more })
    // The service's order: the earned ones, then the locked, categories interleaved.
    const listed: Badge[] = [
      badge('epic', 'Epic Ensemble', 'Collector', { unlockedAt: Date.UTC(2023, 3, 2) }),
      badge('citizen', 'Decentraland Citizen', 'Explorer', { unlockedAt: Date.UTC(2024, 8, 4) }),
      badge('regal', 'Regally Rare', 'Collector', { unlockedAt: Date.UTC(2022, 0, 9) }),
      badge('voyager', 'Vertical Voyager', 'Explorer', { locked: true }),
      badge('pro', 'Profile Pro', 'Socializer', { locked: true })
    ]
    const open = async (badges: Badge[] = listed) => {
      render(<ProfilePassport profile={{ ...profile, badges }} isSelf onClose={vi.fn()} />)
      await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
    }
    const pills = (): HTMLElement[] => within(screen.getByRole('group', { name: 'Badge categories' })).getAllByRole('button')
    const cardNames = (): string[] =>
      screen
        .getAllByRole('button')
        .filter((b) => b.className.includes('badgeCard'))
        .map((c) => c.querySelector('[class*="badgeName"]')!.textContent ?? '')

    it('should head each category in use, in the known order, with its cards in the order listed', async () => {
      await open()
      expect(screen.getAllByRole('heading', { level: 3 }).map((h) => h.textContent)).toEqual(['Explorer', 'Collector', 'Socializer'])
      expect(cardNames()).toEqual(['Decentraland Citizen', 'Vertical Voyager', 'Epic Ensemble', 'Regally Rare', 'Profile Pro'])
    })

    it('should offer All and a pill for each category in use, All pressed', async () => {
      await open()
      expect(pills().map((p) => p.textContent)).toEqual(['All', 'Explorer', 'Collector', 'Socializer'])
      expect(pills().map((p) => p.getAttribute('aria-pressed'))).toEqual(['true', 'false', 'false', 'false'])
    })

    it('should open on the first card on screen, not the first of the list', async () => {
      await open()
      expect(screen.getByRole('heading', { name: 'Decentraland Citizen' })).toBeInTheDocument()
    })

    it('should show one category alone, without its heading, on its first card', async () => {
      await open()
      await userEvent.click(screen.getByRole('button', { name: /^Vertical Voyager/ }))
      await userEvent.click(screen.getByRole('button', { name: 'Collector' }))
      expect(screen.getByRole('button', { name: 'Collector' })).toHaveAttribute('aria-pressed', 'true')
      expect(screen.queryByRole('heading', { level: 3 })).not.toBeInTheDocument()
      expect(cardNames()).toEqual(['Epic Ensemble', 'Regally Rare'])
      expect(screen.getByRole('heading', { name: 'Epic Ensemble' })).toBeInTheDocument()
    })

    it('should go back to the first card of all when All is pressed again', async () => {
      await open()
      await userEvent.click(screen.getByRole('button', { name: 'Socializer' }))
      expect(screen.getByRole('heading', { name: 'Profile Pro' })).toBeInTheDocument()
      await userEvent.click(screen.getByRole('button', { name: 'All' }))
      expect(screen.getByRole('heading', { name: 'Decentraland Citizen' })).toBeInTheDocument()
      expect(screen.getAllByRole('heading', { level: 3 })).toHaveLength(3)
    })

    it('should keep the picked card when the pressed pill is pressed again', async () => {
      await open()
      await userEvent.click(screen.getByRole('button', { name: /^Regally Rare/ }))
      await userEvent.click(screen.getByRole('button', { name: 'All' }))
      expect(screen.getByRole('heading', { name: 'Regally Rare' })).toBeInTheDocument()
    })

    it('should draw no pills for a single category, and still head it', async () => {
      await open(listed.filter((b) => b.category === 'Collector'))
      expect(screen.queryByRole('group', { name: 'Badge categories' })).not.toBeInTheDocument()
      expect(screen.getAllByRole('heading', { level: 3 }).map((h) => h.textContent)).toEqual(['Collector'])
    })

    it('should match a known category whatever its case, and list an unknown one after the known', async () => {
      await open([badge('fest', 'Festival', 'Seasonal'), badge('land', 'LAND Architect', 'builder'), badge('citizen', 'Decentraland Citizen', 'EXPLORER')])
      expect(pills().map((p) => p.textContent)).toEqual(['All', 'Explorer', 'Builder', 'Seasonal'])
      expect(cardNames()).toEqual(['Decentraland Citizen', 'LAND Architect', 'Festival'])
    })

    it('should keep one group for an unknown category written in two cases, named as first written', async () => {
      await open([badge('fest', 'Festival', 'Seasonal'), badge('citizen', 'Decentraland Citizen', 'Explorer'), badge('snow', 'Snow Day', 'seasonal')])
      expect(pills().map((p) => p.textContent)).toEqual(['All', 'Explorer', 'Seasonal'])
      expect(cardNames()).toEqual(['Decentraland Citizen', 'Festival', 'Snow Day'])
    })

    it('should head the badges that came with no category Other, after every category', async () => {
      await open([badge('bare', 'Bare', undefined), badge('fest', 'Festival', 'Seasonal'), badge('blank', 'Blank', '  '), badge('citizen', 'Decentraland Citizen', 'Explorer')])
      expect(screen.getAllByRole('heading', { level: 3 }).map((h) => h.textContent)).toEqual(['Explorer', 'Seasonal', 'Other'])
      expect(cardNames()).toEqual(['Decentraland Citizen', 'Festival', 'Bare', 'Blank'])
    })

    it('should tell a category named All from the filter that shows them all', async () => {
      await open([badge('citizen', 'Decentraland Citizen', 'Explorer'), badge('odd', 'Odd One', 'All')])
      expect(pills().map((p) => p.getAttribute('aria-pressed'))).toEqual(['true', 'false', 'false'])
      await userEvent.click(pills()[2]!)
      expect(pills().map((p) => p.getAttribute('aria-pressed'))).toEqual(['false', 'false', 'true'])
      expect(cardNames()).toEqual(['Odd One'])
    })

    it('should go back to All when the category shown is no longer among the badges', async () => {
      const show = (badges: Badge[]): React.JSX.Element => <ProfilePassport profile={{ ...profile, badges }} isSelf onClose={vi.fn()} />
      const { rerender } = render(show(listed))
      await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
      await userEvent.click(screen.getByRole('button', { name: 'Socializer' }))
      expect(cardNames()).toEqual(['Profile Pro'])
      rerender(show(listed.filter((b) => b.category !== 'Socializer')))
      expect(pills().map((p) => p.getAttribute('aria-pressed'))).toEqual(['true', 'false', 'false'])
      expect(screen.getAllByRole('heading', { level: 3 }).map((h) => h.textContent)).toEqual(['Explorer', 'Collector'])
    })

    it('should list every badge in one grid when every category is blank', async () => {
      await open(listed.map((b) => ({ ...b, category: '  ' })))
      expect(screen.queryByRole('group', { name: 'Badge categories' })).not.toBeInTheDocument()
      expect(screen.queryByRole('heading', { level: 3 })).not.toBeInTheDocument()
      expect(cardNames()).toHaveLength(5)
    })

    it('should list every badge in one grid, without pills or headings, when none has a category', async () => {
      await open(listed.map((b) => ({ ...b, category: undefined })))
      expect(screen.queryByRole('group', { name: 'Badge categories' })).not.toBeInTheDocument()
      expect(screen.queryByRole('heading', { level: 3 })).not.toBeInTheDocument()
      expect(cardNames()).toEqual(['Epic Ensemble', 'Decentraland Citizen', 'Regally Rare', 'Vertical Voyager', 'Profile Pro'])
    })
  })

  it('a tiered badge with no step done shows its bar without NEXT TIER on the card', async () => {
    const fresh = { ...profile.badges![1], progress: { done: 0, target: 50 } }
    render(<ProfilePassport profile={{ ...profile, badges: [fresh] }} isSelf onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
    expect(screen.getAllByRole('progressbar')).toHaveLength(2)
    // The detail still names the next tier; the card's own "NEXT TIER" waits for the first step.
    expect(screen.getAllByText(/NEXT TIER/)).toHaveLength(1)
    expect(screen.getByText(/NEXT TIER/)).toHaveTextContent('NEXT TIER: Bronze')
  })

  it('a badge whose target is 0 draws no progress bar', async () => {
    const none = { ...profile.badges![1], progress: { done: 0, target: 0 } }
    render(<ProfilePassport profile={{ ...profile, badges: [none] }} isSelf onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
    expect(screen.queryByRole('progressbar')).not.toBeInTheDocument()
    expect(screen.queryByText('0/0')).not.toBeInTheDocument()
  })

  it('your own tiered badge with every tier reached says so on its card and beside its tiers', async () => {
    const done = { ...profile.badges![1], progress: undefined, tiers: profile.badges![1].tiers!.map((t) => ({ ...t, unlockedAt: 1 })) }
    const { unmount } = render(<ProfilePassport profile={{ ...profile, badges: [done] }} isSelf onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
    expect(screen.getByText('ACHIEVED')).toBeInTheDocument()
    expect(screen.getByText('TOP TIER ACHIEVED')).toBeInTheDocument()
    unmount()
    render(<ProfilePassport profile={{ ...profile, badges: [done] }} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
    expect(screen.queryByText('ACHIEVED')).not.toBeInTheDocument()
    expect(screen.queryByText('TOP TIER ACHIEVED')).not.toBeInTheDocument()
  })

  it('a passport without badges says so on the Badges tab', async () => {
    render(<ProfilePassport profile={{ ...profile, badges: [] }} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
    expect(screen.getByText('No badges achieved.')).toBeInTheDocument()
  })

  it('shows a graceful empty state when the user has no details', () => {
    render(<ProfilePassport profile={{ address: '0xnobody', name: 'Nobody', hasClaimedName: false, isGuest: false }} onClose={vi.fn()} />)
    expect(screen.getByText(/no details to show/i)).toBeInTheDocument()
  })

  it('switches tabs (Photos shows its empty state)', async () => {
    setPublicReelFetcher(async () => ({ ok: true, photos: [], total: 0, max: 500 }))
    render(<ProfilePassport profile={profile} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('tab', { name: 'PHOTOS' }))
    expect(await screen.findByText('No photos here yet!')).toBeInTheDocument()
  })
})

// Equipped Wearables / Equipped Emotes — the passport's read-only item grid (unity-explorer's
// EquippedItems module). The rules pinned here: what earns a tile, what earns VIEW or BUY, and the
// section order the Overview tab is supposed to follow.
const SHOP_TIARA = 'https://decentraland.org/shop/item/0xc0ffee/3'
const SHOP_DISCO = 'https://decentraland.org/shop/item/0xdecade/1'

const TIARA: Wearable = {
  urn: 'urn:decentraland:matic:collections-v2:0xc0ffee:3',
  name: 'Neon Tiara', rarity: 'legendary', category: 'tiara', equipped: true, shopUrl: SHOP_TIARA
}
const BASE_HAIR: Wearable = {
  urn: 'urn:decentraland:off-chain:base-avatars:casual_hair_01',
  name: 'Casual Hair', rarity: 'base', category: 'hair', equipped: true // off-chain: no listing
}
const BODY_SHAPE: Wearable = {
  urn: 'urn:decentraland:off-chain:base-avatars:BaseFemale',
  name: 'Base Female', rarity: 'base', category: 'body_shape', equipped: true
}
const DISCO: Emote = { slot: 0, urn: 'urn:decentraland:matic:collections-v2:0xdecade:1', name: 'Disco', rarity: 'epic', shopUrl: SHOP_DISCO }
const WAVE: Emote = { slot: 1, urn: 'urn:decentraland:off-chain:base-emotes:wave', name: 'Wave', rarity: 'base' }

const equippedProfile: Profile = {
  ...profile,
  links: undefined,
  equippedWearables: [TIARA, BASE_HAIR, BODY_SHAPE],
  equippedEmotes: [DISCO, WAVE]
}

describe('passport equipped items', () => {
  it('renders one Equipped Items section with a tile per item, wearables then emotes', () => {
    render(<ProfilePassport profile={equippedProfile} onClose={vi.fn()} />)
    expect(screen.getByRole('heading', { name: 'Equipped Items' })).toBeInTheDocument()
    for (const name of ['Neon Tiara', 'Casual Hair', 'Disco', 'Wave']) {
      expect(screen.getByText(name)).toBeInTheDocument()
    }
  })

  it('shows a VIEW link only for on-chain collectibles', () => {
    render(<ProfilePassport profile={equippedProfile} onClose={vi.fn()} />)
    // One per collectible (the tiara + the Disco emote); the base hair and base emote get none.
    const shop = screen.getAllByRole('link', { name: 'View' })
    expect(shop.map((a) => a.getAttribute('href')).sort()).toEqual([SHOP_TIARA, SHOP_DISCO].sort())
    for (const a of shop) {
      expect(a).toHaveAttribute('target', '_blank')
      expect(a).toHaveAttribute('rel', 'noopener noreferrer')
    }
  })

  it('opens a Polygon collectible in the in-world Shop where the host has one, and links any other listed item', async () => {
    const C = '0xc0ffee0000000000000000000000000000000000'
    const tiara: Wearable = { ...TIARA, urn: `urn:decentraland:matic:collections-v2:${C}:3` }
    const disco: Emote = { ...DISCO, urn: `urn:decentraland:amoy:collections-v2:${C}:1` }
    const SHOP_L1 = 'https://decentraland.org/shop/item/0xbeef/7'
    const L1_HAT: Wearable = { urn: 'urn:decentraland:ethereum:collections-v1:beef_hats:top_hat', name: 'Top Hat', rarity: 'rare', category: 'hat', equipped: true, shopUrl: SHOP_L1 }
    // a collection urn whose contract is not a 20-byte address: the Shop could not read it, so its page stays
    const SHOP_ODD = 'https://decentraland.org/shop/item/0xodd/2'
    const ODD: Wearable = { urn: 'urn:decentraland:matic:collections-v2:0xodd:2', name: 'Odd Cape', rarity: 'rare', category: 'top_head', equipped: true, shopUrl: SHOP_ODD }
    const onShopItem = vi.fn()
    render(<ProfilePassport profile={{ ...equippedProfile, equippedWearables: [tiara, BASE_HAIR, L1_HAT, ODD], equippedEmotes: [disco, WAVE] }} onShopItem={onShopItem} onClose={vi.fn()} />)
    // the tiara and the Disco emote: buttons into the in-world Shop; the Ethereum hat and the odd cape: their pages
    const buttons = screen.getAllByRole('button', { name: 'View' })
    expect(buttons).toHaveLength(2)
    expect(screen.getAllByRole('link', { name: 'View' }).map((a) => a.getAttribute('href'))).toEqual([SHOP_L1, SHOP_ODD])
    await userEvent.click(buttons[0]!)
    await userEvent.click(buttons[1]!)
    // each in its own catalogue: the tiara in Wearables, the Disco emote in Emotes
    expect(onShopItem.mock.calls).toEqual([[tiara.urn, 'wearable'], [disco.urn, 'emote']])
    // picking the card does the same; the cards whose items it can't list have no such button
    await userEvent.click(screen.getByRole('button', { name: 'Open Neon Tiara in the Shop' }))
    await userEvent.click(screen.getByRole('button', { name: 'Open Disco in the Shop' }))
    expect(onShopItem.mock.calls.slice(2)).toEqual([[tiara.urn, 'wearable'], [disco.urn, 'emote']])
    expect(screen.queryByRole('button', { name: 'Open Top Hat in the Shop' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Open Odd Cape in the Shop' })).toBeNull()
  })

  it("opens a listed emote in the Shop when its card is picked, and still plays a base emote's", async () => {
    const C = '0xc0ffee0000000000000000000000000000000000'
    const disco: Emote = { ...DISCO, urn: `urn:decentraland:matic:collections-v2:${C}:1` }
    const slot = vi.fn((_: PassportAvatarSlot) => <div data-testid="live-avatar" />)
    const onShopItem = vi.fn()
    const onPlayEmote = vi.fn()
    render(<ProfilePassport profile={{ ...equippedProfile, equippedEmotes: [disco, WAVE] }} avatar={slot} onPlayEmote={onPlayEmote} onShopItem={onShopItem} onClose={vi.fn()} />)
    act(() => slot.mock.calls[0][0].onReady(true))
    expect(screen.queryByRole('button', { name: 'Play Disco' })).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'Open Disco in the Shop' }))
    expect(onShopItem).toHaveBeenCalledWith(disco.urn, 'emote')
    await userEvent.click(screen.getByRole('button', { name: 'Play Wave' }))
    expect(onPlayEmote).toHaveBeenCalledWith(WAVE.urn)
    expect(onPlayEmote).toHaveBeenCalledTimes(1)
  })

  it('gives an item with no listing no action', () => {
    render(<ProfilePassport profile={equippedProfile} onClose={vi.fn()} />)
    const hair = screen.getByText('Casual Hair').closest('article') as HTMLElement
    expect(within(hair).queryByRole('link')).toBeNull()
    expect(within(hair).queryByRole('button')).toBeNull()
  })

  it('asks the catalogue once which listed items are on sale, and not about base items', async () => {
    const fetchMock = stubSales()
    render(<ProfilePassport profile={equippedProfile} onClose={vi.fn()} />)
    await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    const url = new URL(String(fetchMock.mock.calls[0]![0]))
    expect(url.pathname.endsWith('/v3/catalog/items')).toBe(true)
    expect(url.searchParams.getAll('urn').sort()).toEqual([TIARA.urn, DISCO.urn].sort())
    expect(url.searchParams.get('first')).toBe('2')
  })

  it('asks nothing when no equipped item has a listing', () => {
    const fetchMock = stubSales()
    render(<ProfilePassport profile={{ ...equippedProfile, equippedWearables: [BASE_HAIR], equippedEmotes: [WAVE] }} onClose={vi.fn()} />)
    expect(fetchMock).not.toHaveBeenCalled()
  })

  it('offers BUY, the price and a link to its page on an item on sale, and VIEW on the rest', async () => {
    // the catalogue answers in its own case
    stubSales([
      { urn: TIARA.urn.replace('0xc0ffee', '0xC0FFEE'), isOnSale: true, priceCredits: 13 },
      { urn: DISCO.urn, isOnSale: false, priceCredits: 0 }
    ])
    render(<ProfilePassport profile={equippedProfile} onClose={vi.fn()} />)
    const tiara = screen.getByText('Neon Tiara').closest('article') as HTMLElement
    expect((await within(tiara).findByRole('link', { name: 'Buy' })).getAttribute('href')).toBe(SHOP_TIARA)
    expect(within(tiara).getByRole('link', { name: 'Open Neon Tiara on the web' }).getAttribute('href')).toBe(SHOP_TIARA)
    // the price stands in the card, under the rarity tag; no ribbon repeats it
    expect(within(tiara).getByText('13').closest('[class*="meta"]')).toContainElement(within(tiara).getByText(TIARA.rarity!))
    expect(within(tiara).getByText(/credits/)).toBeInTheDocument()
    expect(within(tiara).queryByText('On sale')).toBeNull()
    expect(within(tiara).queryByRole('link', { name: 'View' })).toBeNull()
    // the design's sm buttons
    expect(within(tiara).getByRole('link', { name: 'Buy' })).toHaveAttribute('data-size', 'sm')
    expect(within(tiara).getByRole('link', { name: 'Buy' })).toHaveAttribute('data-variant', 'primary')

    const disco = screen.getByText('Disco').closest('article') as HTMLElement
    expect(within(disco).getByRole('link', { name: 'View' })).toHaveAttribute('data-variant', 'secondaryLight')
    expect(within(disco).queryByText(/credits/)).toBeNull()
  })

  it('offers BUY without a price line when the sale has no Credits price', async () => {
    stubSales([{ urn: TIARA.urn, isOnSale: true, priceCredits: 0 }])
    render(<ProfilePassport profile={equippedProfile} onClose={vi.fn()} />)
    const tiara = screen.getByText('Neon Tiara').closest('article') as HTMLElement
    expect(await within(tiara).findByRole('link', { name: 'Buy' })).toBeInTheDocument()
    expect(within(tiara).queryByText(/credits/)).toBeNull()
  })

  it('opens an item on sale in the in-world Shop from BUY, and keeps the link to its page', async () => {
    const C = '0xc0ffee0000000000000000000000000000000000'
    const tiara: Wearable = { ...TIARA, urn: `urn:decentraland:matic:collections-v2:${C}:3` }
    stubSales([{ urn: tiara.urn, isOnSale: true, priceCredits: 13 }])
    const onShopItem = vi.fn()
    render(<ProfilePassport profile={{ ...equippedProfile, equippedWearables: [tiara], equippedEmotes: [] }} onShopItem={onShopItem} onClose={vi.fn()} />)
    await userEvent.click(await screen.findByRole('button', { name: 'Buy' }))
    expect(onShopItem).toHaveBeenCalledWith(tiara.urn, 'wearable')
    expect(screen.getByRole('link', { name: 'Open Neon Tiara on the web' }).getAttribute('href')).toBe(SHOP_TIARA)
  })

  it('buys an item on sale right over the passport from BUY where the host can, saying how BUY was pressed', async () => {
    const C = '0xc0ffee0000000000000000000000000000000000'
    const tiara: Wearable = { ...TIARA, urn: `urn:decentraland:matic:collections-v2:${C}:3` }
    const disco: Emote = { ...DISCO, urn: `urn:decentraland:matic:collections-v2:${C}:1` }
    stubSales([
      { urn: tiara.urn, isOnSale: true, priceCredits: 13 },
      { urn: disco.urn, isOnSale: true, priceCredits: 5 }
    ])
    const onShopItem = vi.fn()
    const onBuyItem = vi.fn()
    render(<ProfilePassport profile={{ ...equippedProfile, equippedWearables: [tiara], equippedEmotes: [disco] }} onShopItem={onShopItem} onBuyItem={onBuyItem} onClose={vi.fn()} />)
    const [tiaraBuy, discoBuy] = await screen.findAllByRole('button', { name: 'Buy' })
    await userEvent.click(tiaraBuy!)
    discoBuy!.focus()
    await userEvent.keyboard('{Enter}')
    expect(onBuyItem.mock.calls).toEqual([
      [tiara.urn, 'wearable', 'pointer'],
      [disco.urn, 'emote', 'keyboard']
    ])
    expect(onShopItem).not.toHaveBeenCalled()
    // the card itself still opens the item in the Shop
    await userEvent.click(screen.getByRole('button', { name: 'Open Neon Tiara in the Shop' }))
    expect(onShopItem).toHaveBeenCalledWith(tiara.urn, 'wearable')
  })

  it('opens an item off sale in the Shop from VIEW, never its purchase', async () => {
    const C = '0xc0ffee0000000000000000000000000000000000'
    const tiara: Wearable = { ...TIARA, urn: `urn:decentraland:matic:collections-v2:${C}:3` }
    stubSales([{ urn: tiara.urn, isOnSale: false, priceCredits: 0 }])
    const onShopItem = vi.fn()
    const onBuyItem = vi.fn()
    render(<ProfilePassport profile={{ ...equippedProfile, equippedWearables: [tiara], equippedEmotes: [] }} onShopItem={onShopItem} onBuyItem={onBuyItem} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'View' }))
    expect(onShopItem).toHaveBeenCalledWith(tiara.urn, 'wearable')
    expect(onBuyItem).not.toHaveBeenCalled()
  })

  it('leaves every card on VIEW when the sale lookup fails, and logs the failure', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const fetchMock = stubSales('fail')
    render(<ProfilePassport profile={equippedProfile} onClose={vi.fn()} />)
    await waitFor(() => expect(fetchMock).toHaveBeenCalled())
    await waitFor(() => expect(warn).toHaveBeenCalledTimes(1))
    expect(String(warn.mock.calls[0]![0])).toContain('[passport]')
    expect(screen.getAllByRole('link', { name: 'View' })).toHaveLength(2)
    expect(screen.queryByText('On sale')).toBeNull()
    warn.mockRestore()
  })

  it('aborts the sale lookup when the passport closes, without logging it', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    let signal: AbortSignal | undefined
    const fetchMock = vi.fn(
      (_input: RequestInfo | URL, init?: RequestInit) =>
        new Promise<Response>((_resolve, reject) => {
          signal = init?.signal ?? undefined
          signal?.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')))
        })
    )
    vi.stubGlobal('fetch', fetchMock)
    const { unmount } = render(<ProfilePassport profile={equippedProfile} onClose={vi.fn()} />)
    await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    expect(signal?.aborted).toBe(false)
    unmount()
    expect(signal?.aborted).toBe(true)
    await act(async () => {})
    expect(warn).not.toHaveBeenCalled()
    warn.mockRestore()
  })

  it('drops a sale answer that lands after the equipped items changed', async () => {
    let answer: (response: Response) => void = () => {}
    const fetchMock = vi.fn((_input: RequestInfo | URL) => new Promise<Response>((resolve) => (answer = resolve)))
    vi.stubGlobal('fetch', fetchMock)
    const { rerender } = render(<ProfilePassport profile={equippedProfile} onClose={vi.fn()} />)
    await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    const first = answer
    // the emote goes, so the set asked about is another one
    rerender(<ProfilePassport profile={{ ...equippedProfile, equippedEmotes: [WAVE] }} onClose={vi.fn()} />)
    await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2))
    await act(async () => first(Response.json({ data: [{ urn: TIARA.urn, isOnSale: true, priceCredits: 13 }] })))
    expect(screen.queryByText('On sale')).toBeNull()
    await act(async () => answer(Response.json({ data: [] })))
    expect(screen.getByRole('link', { name: 'View' })).toBeInTheDocument()
  })

  it('drops the body shape (Unity skips BODY_SHAPE before filling the grid)', () => {
    render(<ProfilePassport profile={equippedProfile} onClose={vi.fn()} />)
    expect(screen.queryByText('Base Female')).toBeNull()
  })

  // The same emote can sit in two wheel slots (the emote list isn't deduped, unlike the wearable
  // set). Both tiles render either way on the first pass, so the thing to pin is that they carry
  // DISTINCT keys — with a duplicate key React's reconciliation of this list is undefined.
  it('gives the same emote in two wheel slots distinct keys', () => {
    const warn = vi.spyOn(console, 'error').mockImplementation(() => {})
    const twice: Emote[] = [{ ...WAVE, slot: 1 }, { ...WAVE, slot: 4 }]
    render(<ProfilePassport profile={{ ...equippedProfile, equippedEmotes: twice }} onClose={vi.fn()} />)
    expect(screen.getAllByText('Wave')).toHaveLength(2)
    expect(warn.mock.calls.flat().join(' ')).not.toMatch(/same key/i)
    warn.mockRestore()
  })

  it('orders the Overview as About → Equipped → Badges', () => {
    render(<ProfilePassport profile={equippedProfile} onClose={vi.fn()} />)
    const titles = screen.getAllByRole('heading', { level: 2 }).map((h) => h.textContent)
    expect(titles).toEqual(['About', 'Equipped Items', 'Badges'])
  })

  it('gives the Overview\'s three cards the one fill', () => {
    render(<ProfilePassport profile={equippedProfile} onClose={vi.fn()} />)
    const cards = screen.getAllByRole('heading', { level: 2 }).map((h) => h.closest('section') as HTMLElement)
    expect(cards).toHaveLength(3)
    for (const card of cards) {
      expect(card.className).toMatch(/_card_/)
      expect(card.className).not.toMatch(/_cardLight_/)
    }
  })

  it('keeps the section while either kind is equipped', () => {
    render(<ProfilePassport profile={{ ...equippedProfile, equippedEmotes: [] }} onClose={vi.fn()} />)
    expect(screen.getByRole('heading', { name: 'Equipped Items' })).toBeInTheDocument()
    expect(screen.queryByText('Disco')).toBeNull()
  })

  it('counts as Overview content on its own (no empty state)', () => {
    const onlyEquipped: Profile = {
      address: '0xnobody', name: 'Nobody', hasClaimedName: false, isGuest: false,
      equippedWearables: [TIARA]
    }
    render(<ProfilePassport profile={onlyEquipped} onClose={vi.fn()} />)
    expect(screen.queryByText(/no details to show/i)).toBeNull()
    expect(screen.getByText('Neon Tiara')).toBeInTheDocument()
  })

  it('a body-shape-only equipped set leaves no section behind', () => {
    render(<ProfilePassport profile={{ ...equippedProfile, equippedWearables: [BODY_SHAPE], equippedEmotes: [] }} onClose={vi.fn()} />)
    expect(screen.queryByRole('heading', { name: 'Equipped Items' })).toBeNull()
  })
})

describe('passport photos', () => {
  const reel: GalleryPhoto[] = Array.from({ length: 3 }, (_, i) => ({ id: `p${i}`, url: `https://img/${i}.jpg`, thumbnailUrl: `https://img/${i}_t.jpg`, dateTime: '1707000000', isPublic: true }))
  const actions = (): PassportPhotoActions => ({
    setPublic: vi.fn(async () => ({ ok: true })),
    remove: vi.fn(async () => ({ ok: true })),
    metas: {},
    loadPhoto: vi.fn(),
    loadWearables: vi.fn(async () => []),
    onJumpIn: vi.fn(() => true)
  })
  async function openPhotos(isSelf: boolean, a = actions()): Promise<PassportPhotoActions> {
    const fetcher = vi.fn(async (_address: string, offset: number, limit: number) => ({ ok: true, photos: reel.slice(offset, offset + limit), total: reel.length, max: 500 }))
    setPublicReelFetcher(fetcher)
    render(
      <>
        <ProfilePassport profile={profile} isSelf={isSelf} onClose={vi.fn()} photoActions={a} />
        <PopupHost />
      </>
    )
    await userEvent.click(screen.getByRole('tab', { name: 'PHOTOS' }))
    const buttons = await screen.findAllByRole('button', { name: 'Open photo' })
    for (const b of buttons) fireEvent.load(b.querySelector('img') as HTMLImageElement)
    expect(fetcher).toHaveBeenCalledWith(profile.address.toLowerCase(), 0, 100)
    return a
  }

  it('lists the public reel; another player\'s photos have no options', async () => {
    await openPhotos(false)
    expect(screen.getAllByRole('button', { name: 'Open photo' })).toHaveLength(3)
    expect(screen.queryByRole('button', { name: 'Photo options' })).toBeNull()
  })

  it("the passport's photos offer no Select, on your own passport too", async () => {
    await openPhotos(true)
    expect(screen.queryByRole('button', { name: 'SELECT' })).toBeNull()
    expect(screen.queryByRole('checkbox', { name: /^Select photo/ })).toBeNull()
  })

  it('the photo viewer opens outside the passport panel', async () => {
    await openPhotos(false)
    await userEvent.click(screen.getAllByRole('button', { name: 'Open photo' })[0])
    expect(screen.getByRole('dialog', { name: 'Photo' }).closest('[data-tab]')).toBeNull()
  })

  it.each([
    ['your own', true],
    ["another player's", false]
  ])('an empty reel on %s passport: the public-photos line shows only to the owner', async (_whose, isSelf) => {
    setPublicReelFetcher(async () => ({ ok: true, photos: [], total: 0, max: 500 }))
    render(<ProfilePassport profile={profile} isSelf={isSelf} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('tab', { name: 'PHOTOS' }))
    expect(await screen.findByText('No photos here yet!')).toBeInTheDocument()
    expect(screen.queryAllByText(/Set your photos as public/)).toHaveLength(isSelf ? 1 : 0)
  })

  it('your own photos have every option, Delete included', async () => {
    await openPhotos(true)
    await userEvent.click(screen.getAllByRole('button', { name: 'Photo options' })[0])
    const menu = screen.getByRole('menu', { name: 'Photo options' })
    expect(within(menu).getByRole('menuitemcheckbox', { name: 'Set as Public' })).toHaveAttribute('aria-checked', 'true')
    expect(within(menu).getAllByRole('menuitem').map((b) => b.textContent)).toEqual(['Share on X', 'Copy Link', 'Download', 'Delete'])
  })

  it('Delete from the grid asks first, then deletes and drops the photo', async () => {
    const a = await openPhotos(true)
    await userEvent.click(screen.getAllByRole('button', { name: 'Photo options' })[1])
    await userEvent.click(within(screen.getByRole('menu', { name: 'Photo options' })).getByRole('menuitem', { name: 'Delete' }))
    expect(a.remove).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('button', { name: 'DELETE' }))
    expect(a.remove).toHaveBeenCalledWith('p1')
    await waitFor(() => expect(screen.getAllByRole('button', { name: 'Open photo' })).toHaveLength(2))
  })

  it('making a photo private takes it off the grid at once and closes its menu', async () => {
    const a = await openPhotos(true)
    await userEvent.click(screen.getAllByRole('button', { name: 'Photo options' })[0])
    await userEvent.click(screen.getByRole('menuitemcheckbox', { name: 'Set as Public' }))
    expect(a.setPublic).toHaveBeenCalledWith('p0', false)
    await waitFor(() => expect(screen.getAllByRole('button', { name: 'Open photo' })).toHaveLength(2))
    expect(screen.queryByRole('menu', { name: 'Photo options' })).toBeNull()
  })

  it('a failed private write puts the photo back in its place', async () => {
    const a = actions()
    a.setPublic = vi.fn(async () => ({ ok: false }))
    await openPhotos(true, a)
    await userEvent.click(screen.getAllByRole('button', { name: 'Photo options' })[1])
    await userEvent.click(screen.getByRole('menuitemcheckbox', { name: 'Set as Public' }))
    expect(a.setPublic).toHaveBeenCalledWith('p1', false)
    await waitFor(() => expect(screen.getAllByRole('button', { name: 'Open photo' })).toHaveLength(3))
    const srcs = screen.getAllByRole('button', { name: 'Open photo' }).map((b) => b.querySelector('img')?.getAttribute('src'))
    expect(srcs).toEqual(['https://img/0_t.jpg', 'https://img/1_t.jpg', 'https://img/2_t.jpg'])
  })

  it('a thumbnail opens the photo viewer', async () => {
    const a = await openPhotos(false)
    await userEvent.click(screen.getAllByRole('button', { name: 'Open photo' })[1])
    expect(screen.getByRole('dialog', { name: 'Photo' })).toBeInTheDocument()
    expect(a.loadPhoto).toHaveBeenCalledWith('p1')
    expect(screen.queryByRole('button', { name: /Delete/ })).toBeNull()
  })
})

describe('when the passport can play an equipped emote on its avatar', () => {
  const show = (onPlayEmote: (urn: string) => void, ready = true) => {
    const slot = vi.fn((_: PassportAvatarSlot) => <div data-testid="live-avatar" />)
    const view = render(<ProfilePassport profile={equippedProfile} avatar={slot} onPlayEmote={onPlayEmote} onClose={vi.fn()} />)
    if (ready) act(() => slot.mock.calls[0][0].onReady(true))
    return { ...view, slot }
  }

  it('should play the emote of the tile that is clicked, by its picture button or anywhere on the tile', async () => {
    const onPlayEmote = vi.fn()
    show(onPlayEmote)
    await userEvent.click(screen.getByRole('button', { name: 'Play Disco' }))
    expect(onPlayEmote).toHaveBeenLastCalledWith(DISCO.urn)
    await userEvent.click(screen.getByText('Wave'))
    expect(onPlayEmote).toHaveBeenLastCalledWith(WAVE.urn)
  })

  it('should leave the tile\'s VIEW link to open the shop alone', async () => {
    const onPlayEmote = vi.fn()
    show(onPlayEmote)
    const shop = screen.getAllByRole('link', { name: 'View' }).find((link) => link.getAttribute('href') === SHOP_DISCO)!
    shop.addEventListener('click', (e) => e.preventDefault())
    await userEvent.click(shop)
    expect(onPlayEmote).not.toHaveBeenCalled()
  })

  it('should give the emote tiles no button until the avatar is drawn, nor once it is gone', async () => {
    const onPlayEmote = vi.fn()
    const { slot } = show(onPlayEmote, false)
    expect(screen.queryByRole('button', { name: 'Play Disco' })).toBeNull()
    await userEvent.click(screen.getByText('Wave'))
    expect(onPlayEmote).not.toHaveBeenCalled()
    act(() => slot.mock.calls[0][0].onReady(true))
    expect(screen.getByRole('button', { name: 'Play Disco' })).toBeInTheDocument()
    act(() => slot.mock.calls[0][0].onReady(false))
    expect(screen.queryByRole('button', { name: 'Play Disco' })).toBeNull()
  })

  it('should give the wearable tiles and, without it, the emote tiles no button', () => {
    const { unmount } = show(vi.fn())
    expect(screen.queryByRole('button', { name: /Play Neon Tiara/ })).toBeNull()
    unmount()
    render(<ProfilePassport profile={equippedProfile} onClose={vi.fn()} />)
    expect(screen.queryByRole('button', { name: 'Play Disco' })).toBeNull()
  })
})
