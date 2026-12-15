import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { GalleryPage } from '../../features/gallery/GalleryPage'
import { reelToastPlace } from '../../features/gallery/reelActions'
import { dispatchCancelLayer } from '@explorer-core/lib/cancelLayers'
import { pending } from '@explorer-core/lib/analytics'
import type { GalleryState, ProfileState, ReelPage } from '../../features/session/useEngineSession'
import { fakeProfileState } from '../harness'
import type { GalleryPhoto } from '@explorer-core/engine/protocol'
import { PopupHost, ToastHost, closeTopPopup, dismissToast, hasOpenPopup, openPopup } from '../../design'
import { expectConsoleOutput } from '@explorer-core/test/console'

const profile: ProfileState = fakeProfileState({
  data: { address: '0xme', name: 'Mojito', hasClaimedName: true, isGuest: false }
})

// Two photos in different months (unix seconds) → exercises month grouping.
const FEB = '1707000000' // ~Feb 2024
const JAN = '1704600000' // ~Jan 2024
const photos: GalleryPhoto[] = [
  { id: 'p-feb', url: 'https://img/feb.jpg', thumbnailUrl: 'https://img/feb_t.jpg', dateTime: FEB, isPublic: false },
  { id: 'p-jan', url: 'https://img/jan.jpg', thumbnailUrl: 'https://img/jan_t.jpg', dateTime: JAN, isPublic: true }
]

function gallery(reel: GalleryPhoto[], over: Partial<GalleryState> = {}): GalleryState {
  return {
    open: true,
    toggle: vi.fn(),
    fetchPage: vi.fn(
      async (offset: number, limit: number): Promise<ReelPage> => ({ ok: true, photos: reel.slice(offset, offset + limit), total: reel.length, max: 500 })
    ),
    metas: {},
    loadPhoto: vi.fn(),
    loadWearables: vi.fn(async () => []),
    setPublic: vi.fn(async () => ({ ok: true })),
    remove: vi.fn(async () => ({ ok: true, current: reel.length - 1, max: 500 })),
    ...over
  }
}

function renderPage(g: GalleryState, props: Partial<Parameters<typeof GalleryPage>[0]> = {}) {
  return render(
    <>
      <GalleryPage
        gallery={g}
        profile={profile}
        onNavigate={vi.fn()}
        onJumpIn={props.onJumpIn ?? vi.fn()}
        onViewProfile={props.onViewProfile ?? vi.fn()}
      />
      <PopupHost />
    </>
  )
}

// The page's header band: the heading's own row.
const header = (): HTMLElement => screen.getByRole('heading', { name: 'Gallery' }).parentElement as HTMLElement

// A thumbnail answers clicks and hover once its image has loaded.
async function loadThumbnails(): Promise<HTMLElement[]> {
  const buttons = await screen.findAllByRole('button', { name: 'Open photo' })
  for (const b of buttons) {
    const img = b.querySelector('img')
    if (img != null) fireEvent.load(img)
  }
  return buttons
}

beforeEach(() => {
  Object.assign(navigator, { clipboard: { writeText: vi.fn(async () => undefined) } })
})

// A toast outlives the page that showed it.
const GONE_KEYS = ['camera-reel', 'camera-reel-delete', 'camera-reel-download']
afterEach(() => {
  act(() => {
    for (const key of GONE_KEYS) dismissToast(key)
  })
})

describe('GalleryPage', () => {
  it('renders nothing when closed, and reads nothing', () => {
    const g = gallery(photos, { open: false })
    const { container } = renderPage(g)
    expect(container.querySelector('h1')).toBeNull()
    expect(g.fetchPage).not.toHaveBeenCalled()
  })

  it("places the camera reel's notices on its header band while it is open, and not as the lobby's compact page", async () => {
    expect(reelToastPlace()).toBeUndefined()
    const closed = renderPage(gallery(photos, { open: false }))
    expect(reelToastPlace()).toBeUndefined()
    closed.unmount()
    const open = renderPage(gallery(photos))
    await screen.findAllByRole('button', { name: 'Open photo' })
    expect(reelToastPlace()).toEqual({ y: 104 })
    open.unmount()
    expect(reelToastPlace()).toBeUndefined()
    const compact = render(<GalleryPage gallery={gallery(photos)} profile={profile} onNavigate={vi.fn()} onJumpIn={vi.fn()} compact={{ onTravel: vi.fn() }} />)
    await screen.findAllByRole('button', { name: 'Open photo' })
    expect(reelToastPlace()).toBeUndefined()
    compact.unmount()
  })

  it('shows the empty state when the reel is empty', async () => {
    const { container } = renderPage(gallery([]))
    expect(await screen.findByText('There are no photos yet')).toBeInTheDocument()
    expect(screen.getByText('camera')).toBeInTheDocument()
    // The picture is decoration: the title says it.
    expect(container.querySelector('img[alt=""][width="100"]')).not.toBeNull()
  })

  it('shows the storage meter from the first frame, reading -/- over an empty bar until the reel answers', async () => {
    let answer: (page: ReelPage) => void = () => {}
    const g = gallery(photos, { fetchPage: vi.fn(() => new Promise<ReelPage>((resolve) => (answer = resolve))) })
    renderPage(g)
    expect(screen.getByText('Storage -/- photos taken')).toBeInTheDocument()
    const bar = screen.getByRole('progressbar', { name: 'Storage' })
    expect(bar).toHaveAttribute('aria-valuenow', '0')
    expect(bar).toHaveAttribute('aria-valuetext', 'Unknown')
    expect(screen.getByRole('status', { name: 'Loading' })).toBeInTheDocument()
    await act(async () => answer({ ok: true, photos, total: 2, max: 500 }))
    expect(await screen.findByText('Storage 2/500 photos taken')).toBeInTheDocument()
    expect(bar).toHaveAttribute('aria-valuenow', '2')
    expect(bar).toHaveAttribute('aria-valuemax', '500')
    expect(bar).toHaveAttribute('aria-valuetext', '2 of 500 photos')
  })

  it('keeps reading -/- when the service gives no limit', async () => {
    renderPage(gallery(photos, { fetchPage: vi.fn(async (): Promise<ReelPage> => ({ ok: true, photos, total: 2, max: 0 })) }))
    await screen.findAllByRole('button', { name: 'Open photo' })
    expect(screen.getByText('Storage -/- photos taken')).toBeInTheDocument()
    expect(screen.queryByRole('img', { name: /Your Gallery is full/ })).toBeNull()
  })

  it("warns that the storage is full only at the account's limit, with that limit in the text", async () => {
    const full = 'Your Gallery is full: 2/2. Please download/delete some photos to restore Camera access.'
    renderPage(gallery(photos, { fetchPage: vi.fn(async (): Promise<ReelPage> => ({ ok: true, photos, total: 2, max: 2 })) }))
    const mark = await screen.findByRole('img', { name: full })
    // The tip shows the sentence and leaves saying it to the mark's name.
    const tip = within(header()).getByRole('tooltip')
    expect(tip).toHaveTextContent(full)
    expect(tip.firstElementChild).toHaveAttribute('aria-hidden', 'true')
    expect(mark).not.toHaveAttribute('aria-describedby')
  })

  it('counts the photos over a lowered limit in the storage-full text, as the meter does', async () => {
    renderPage(gallery(photos, { fetchPage: vi.fn(async (): Promise<ReelPage> => ({ ok: true, photos, total: 2, max: 1 })) }))
    expect(await screen.findByText('Storage 2/1 photos taken')).toBeInTheDocument()
    expect(screen.getByRole('img', { name: /^Your Gallery is full: 2\/1\./ })).toBeInTheDocument()
  })

  it('reads -/- with no warning while the first page has failed', async () => {
    expectConsoleOutput('warn', [['[gallery] reel page failed', new Error('bridge gone')]])
    renderPage(gallery(photos, { fetchPage: vi.fn(async (): Promise<ReelPage> => Promise.reject(new Error('bridge gone'))) }))
    expect(await screen.findByText("Your photos couldn't be loaded")).toBeInTheDocument()
    expect(screen.getByText('Storage -/- photos taken')).toBeInTheDocument()
    expect(screen.getByRole('progressbar', { name: 'Storage' })).toHaveAttribute('aria-valuetext', 'Unknown')
    expect(screen.queryByRole('img', { name: /Your Gallery is full/ })).toBeNull()
  })

  it('has no storage warning under the limit', async () => {
    renderPage(gallery(photos))
    expect(await screen.findByText('Storage 2/500 photos taken')).toBeInTheDocument()
    expect(screen.queryByRole('img', { name: /Your Gallery is full/ })).toBeNull()
    expect(within(header()).queryByRole('tooltip')).toBeNull()
  })

  it('reads the first page from offset 0, groups by month and shows storage usage', async () => {
    const g = gallery(photos)
    renderPage(g)
    expect(await screen.findByRole('heading', { name: 'February 2024' })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'January 2024' })).toBeInTheDocument()
    expect(screen.getAllByRole('button', { name: 'Open photo' })).toHaveLength(2)
    expect(screen.getByText('Storage 2/500 photos taken')).toBeInTheDocument()
    expect(g.fetchPage).toHaveBeenCalledWith(0, 100)
  })

  it('pages: the next 100 are read while the end is within 12 photos, until the total is loaded', async () => {
    const reel = Array.from({ length: 230 }, (_, i): GalleryPhoto => ({ id: `r${i}`, url: `https://img/${i}.jpg`, dateTime: FEB }))
    const g = gallery(reel)
    renderPage(g)
    // No layout in the test DOM, so every row counts as on screen: each page asks for the next.
    await waitFor(() => expect(g.fetchPage).toHaveBeenCalledTimes(3))
    expect(vi.mocked(g.fetchPage).mock.calls.map(([offset]) => offset)).toEqual([0, 100, 200])
    expect(await screen.findAllByRole('button', { name: 'Open photo' })).toHaveLength(230)
  })

  it('a first page that fails (even by rejecting) shows an error with Retry, not the empty reel', async () => {
    expectConsoleOutput('warn', [['[gallery] reel page failed', new Error('bridge gone')]])
    let fail = true
    const fetchPage = vi.fn(async (offset: number, limit: number): Promise<ReelPage> => {
      if (fail) throw new Error('bridge gone')
      return { ok: true, photos: photos.slice(offset, offset + limit), total: photos.length, max: 500 }
    })
    renderPage(gallery(photos, { fetchPage }))
    expect(await screen.findByText("Your photos couldn't be loaded")).toBeInTheDocument()
    expect(screen.queryByText('There are no photos yet')).toBeNull()
    fail = false
    await userEvent.click(screen.getByRole('button', { name: 'RETRY' }))
    expect(await screen.findAllByRole('button', { name: 'Open photo' })).toHaveLength(2)
    expect(fetchPage.mock.calls.map(([offset]) => offset)).toEqual([0, 0])
  })

  it('a later page that fails ends the grid with Retry, and paging waits for it', async () => {
    const reel = Array.from({ length: 150 }, (_, i): GalleryPhoto => ({ id: `r${i}`, url: `https://img/${i}.jpg`, dateTime: FEB }))
    let fail = true
    const fetchPage = vi.fn(async (offset: number, limit: number): Promise<ReelPage> => {
      if (offset > 0 && fail) return { ok: false, photos: [], total: 0, max: 0 }
      return { ok: true, photos: reel.slice(offset, offset + limit), total: 150, max: 500 }
    })
    renderPage(gallery(reel, { fetchPage }))
    expect(await screen.findByText("Couldn't load more photos.")).toBeInTheDocument()
    expect(screen.getAllByRole('button', { name: 'Open photo' })).toHaveLength(100)
    expect(fetchPage).toHaveBeenCalledTimes(2)
    fail = false
    await userEvent.click(screen.getByRole('button', { name: 'RETRY' }))
    await waitFor(() => expect(screen.getAllByRole('button', { name: 'Open photo' })).toHaveLength(150))
    expect(screen.queryByText("Couldn't load more photos.")).toBeNull()
    expect(fetchPage.mock.calls.map(([offset]) => offset)).toEqual([0, 100, 100])
  })

  it('a full page with photos dropped for lacking a url is not taken for the last one', async () => {
    const reel = Array.from({ length: 150 }, (_, i): GalleryPhoto => ({ id: `r${i}`, url: `https://img/${i}.jpg`, dateTime: FEB }))
    const fetchPage = vi.fn(
      async (offset: number, limit: number): Promise<ReelPage> =>
        offset === 0
          ? { ok: true, photos: reel.slice(0, 98), received: 100, total: 150, max: 500 }
          : { ok: true, photos: reel.slice(offset, offset + limit), total: 150, max: 500 }
    )
    renderPage(gallery(reel, { fetchPage }))
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(2))
    expect(fetchPage.mock.calls[1][0]).toBe(98)
  })

  it('a page that repeats a photo already held (the reel shifted) shows it once', async () => {
    const reel = Array.from({ length: 150 }, (_, i): GalleryPhoto => ({ id: `r${i}`, url: `https://img/${i}.jpg`, dateTime: FEB }))
    const fetchPage = vi.fn(
      async (offset: number): Promise<ReelPage> =>
        offset === 0 ? { ok: true, photos: reel.slice(0, 100), total: 150, max: 500 } : { ok: true, photos: reel.slice(99, 150), total: 150, max: 500 }
    )
    renderPage(gallery(reel, { fetchPage }))
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(2))
    await waitFor(() => expect(screen.getAllByRole('button', { name: 'Open photo' })).toHaveLength(150))
  })

  it('a delete while a page is on its way asks for that page again from the corrected offset', async () => {
    const reel = Array.from({ length: 230 }, (_, i): GalleryPhoto => ({ id: `r${i}`, url: `https://img/${i}.jpg`, dateTime: FEB }))
    const held: Array<(page: ReelPage) => void> = []
    const fetchPage = vi.fn((offset: number, limit: number): Promise<ReelPage> => {
      if (offset === 0) return Promise.resolve({ ok: true, photos: reel.slice(0, limit), total: 230, max: 500 })
      return new Promise((resolve) => held.push(resolve))
    })
    renderPage(gallery(reel, { fetchPage }))
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(2))
    await loadThumbnails()
    await userEvent.click(screen.getAllByRole('button', { name: 'Photo options' })[0])
    await userEvent.click(within(screen.getByRole('menu', { name: 'Photo options' })).getByRole('menuitem', { name: 'Delete' }))
    await userEvent.click(screen.getByRole('button', { name: 'DELETE' }))
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(3))
    expect(fetchPage.mock.calls.map(([offset]) => offset)).toEqual([0, 100, 99])
    // The stale page is dropped; the re-asked one lands.
    act(() => held[0]({ ok: true, photos: reel.slice(101, 201), total: 229, max: 500 }))
    act(() => held[1]({ ok: true, photos: reel.slice(100, 200), total: 229, max: 500 }))
    await waitFor(() => expect(screen.getAllByRole('button', { name: 'Open photo' })).toHaveLength(199))
    expect(screen.getAllByRole('button', { name: 'Open photo' })[99].querySelector('img')).toHaveAttribute('src', 'https://img/100.jpg')
  })

  it('closing and reopening the gallery does not reopen the photo viewer', async () => {
    const g = gallery(photos)
    const view = renderPage(g)
    const [first] = await loadThumbnails()
    await userEvent.click(first)
    expect(screen.getByRole('dialog', { name: 'Photo' })).toBeInTheDocument()
    const rerender = (open: boolean): void =>
      view.rerender(
        <>
          <GalleryPage gallery={{ ...g, open }} profile={profile} onNavigate={vi.fn()} onJumpIn={vi.fn()} onViewProfile={vi.fn()} />
          <PopupHost />
        </>
      )
    rerender(false)
    rerender(true)
    await loadThumbnails()
    expect(screen.queryByRole('dialog', { name: 'Photo' })).toBeNull()
  })

  describe('with a viewport', () => {
    afterEach(() => vi.restoreAllMocks())

    it('the viewer reads the next page as it nears the loaded end', async () => {
      vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(800)
      vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1900)
      const reel = Array.from({ length: 230 }, (_, i): GalleryPhoto => ({ id: `r${i}`, url: `https://img/${i}.jpg`, dateTime: FEB }))
      const g = gallery(reel)
      renderPage(g)
      const [first] = await loadThumbnails()
      expect(g.fetchPage).toHaveBeenCalledTimes(1)
      await userEvent.click(first)
      // Photo 89 leaves 11 loaded past it, under the 12-photo threshold.
      for (let i = 0; i < 89; i++) fireEvent.keyDown(window, { key: 'ArrowRight' })
      await waitFor(() => expect(g.fetchPage).toHaveBeenCalledWith(100, 100))
    })
  })

  it('opening a photo shows the detail and requests its metadata', async () => {
    const g = gallery(photos)
    renderPage(g)
    const [first] = await loadThumbnails()
    await userEvent.click(first)
    expect(screen.getByRole('dialog', { name: 'Photo' })).toBeInTheDocument()
    expect(g.loadPhoto).toHaveBeenCalledWith('p-feb')
  })

  it('a thumbnail whose image has not loaded does not open', async () => {
    renderPage(gallery(photos))
    const [first] = await screen.findAllByRole('button', { name: 'Open photo' })
    await userEvent.click(first)
    expect(screen.queryByRole('dialog', { name: 'Photo' })).toBeNull()
  })

  it('the open photo is a popup of its own: one Cancel closes it and leaves none', async () => {
    renderPage(gallery(photos))
    const [first] = await loadThumbnails()
    await userEvent.click(first)
    expect(hasOpenPopup()).toBe(true)
    act(() => closeTopPopup())
    expect(screen.queryByRole('dialog', { name: 'Photo' })).toBeNull()
    expect(hasOpenPopup()).toBe(false)
  })

  it('the arrow keys leave the photo alone while another popup is over it', async () => {
    renderPage(gallery(photos))
    const [first] = await loadThumbnails()
    await userEvent.click(first)
    let close = (): void => undefined
    act(() => {
      close = openPopup(() => <div />)
    })
    fireEvent.keyDown(window, { key: 'ArrowRight' })
    expect(screen.queryByRole('button', { name: 'Previous photo' })).toBeNull()
    act(() => close())
    fireEvent.keyDown(window, { key: 'ArrowRight' })
    expect(screen.getByRole('button', { name: 'Previous photo' })).toBeInTheDocument()
  })

  it("places the camera reel's notices over the opened photo, and at the top of the screen while a popup is over it", async () => {
    renderPage(gallery(photos))
    const [first] = await loadThumbnails()
    expect(reelToastPlace()).toEqual({ y: 104 })
    await userEvent.click(first)
    expect(reelToastPlace()).toEqual({ y: 44, dx: -240 })
    let close = (): void => undefined
    act(() => {
      close = openPopup(() => <div />)
    })
    expect(reelToastPlace()).toBeUndefined()
    act(() => close())
    expect(reelToastPlace()).toEqual({ y: 44, dx: -240 })
    act(() => closeTopPopup())
    expect(reelToastPlace()).toEqual({ y: 104 })
  })

  it('Jump In travels to where the photo was taken, from its metadata', async () => {
    const onJumpIn = vi.fn(() => 'sent' as const)
    renderPage(gallery(photos, { metas: { 'p-feb': { sceneName: 'Genesis Plaza', x: -9, y: 14, realm: 'main' } } }), { onJumpIn })
    const [first] = await loadThumbnails()
    await userEvent.click(first)
    await userEvent.click(screen.getByRole('button', { name: /Jump In/i }))
    expect(onJumpIn).toHaveBeenCalledWith({ realm: 'main', x: -9, y: 14 })
  })

  describe('photo options menu', () => {
    async function openMenu(at = 0): Promise<HTMLElement> {
      await loadThumbnails()
      const options = screen.getAllByRole('button', { name: 'Photo options' })
      await userEvent.click(options[at])
      return screen.getByRole('menu', { name: 'Photo options' })
    }

    it('lists the options in order, the toggle showing the photo\'s visibility', async () => {
      renderPage(gallery(photos))
      const menu = await openMenu()
      expect(within(menu).getByRole('menuitemcheckbox', { name: 'Set as Public' })).toHaveAttribute('aria-checked', 'false')
      expect(within(menu).getAllByRole('menuitem').map((b) => b.textContent)).toEqual(['Share on X', 'Copy Link', 'Download', 'Delete'])
      expect(within(menu).getByRole('separator')).toBeInTheDocument()
    })

    it('Set as Public writes the visibility, keeps the menu open and toasts', async () => {
      const g = gallery(photos)
      renderPage(g)
      const menu = await openMenu()
      await userEvent.click(within(menu).getByRole('menuitemcheckbox', { name: 'Set as Public' }))
      expect(g.setPublic).toHaveBeenCalledWith('p-feb', true)
      expect(screen.getByRole('menu', { name: 'Photo options' })).toBeInTheDocument()
      expect(within(menu).getByRole('menuitemcheckbox', { name: 'Set as Public' })).toHaveAttribute('aria-checked', 'true')
    })

    it('Copy Link copies the reel page and closes the menu', async () => {
      renderPage(gallery(photos))
      const menu = await openMenu()
      await userEvent.click(within(menu).getByRole('menuitem', { name: 'Copy Link' }))
      expect(navigator.clipboard.writeText).toHaveBeenCalledWith(expect.stringMatching(/\/reels\/p-feb$/))
      expect(screen.queryByRole('menu', { name: 'Photo options' })).toBeNull()
    })

    it('Share on X opens the post intent with its text and copies it', async () => {
      const open = vi.spyOn(window, 'open').mockReturnValue(null)
      renderPage(gallery(photos))
      const menu = await openMenu()
      await userEvent.click(within(menu).getByRole('menuitem', { name: 'Share on X' }))
      const url = open.mock.calls[0][0] as string
      expect(url.startsWith('https://x.com/intent/post?text=')).toBe(true)
      expect(decodeURIComponent(url)).toContain('Happening right now in @decentraland.\n\nCome hang out 👋')
      expect(navigator.clipboard.writeText).toHaveBeenCalledWith(url)
      open.mockRestore()
    })

    it('takes the storage warning down once a delete makes room', async () => {
      const g = gallery(photos, {
        fetchPage: vi.fn(async (): Promise<ReelPage> => ({ ok: true, photos, total: 2, max: 2 })),
        remove: vi.fn(async () => ({ ok: true, current: 1, max: 2 }))
      })
      renderPage(g)
      expect(await screen.findByRole('img', { name: /Your Gallery is full/ })).toBeInTheDocument()
      const menu = await openMenu()
      await userEvent.click(within(menu).getByRole('menuitem', { name: 'Delete' }))
      await userEvent.click(screen.getByRole('button', { name: 'DELETE' }))
      expect(await screen.findByText('Storage 1/2 photos taken')).toBeInTheDocument()
      expect(screen.queryByRole('img', { name: /Your Gallery is full/ })).toBeNull()
      expect(within(header()).queryByRole('tooltip')).toBeNull()
    })

    it('Delete asks first, then deletes and drops the photo', async () => {
      const first = pending().length
      const g = gallery(photos)
      renderPage(g)
      const menu = await openMenu()
      await userEvent.click(within(menu).getByRole('menuitem', { name: 'Delete' }))
      expect(screen.getByText('Are you sure you want to permanently delete this photo?')).toBeInTheDocument()
      expect(g.remove).not.toHaveBeenCalled()
      expect(pending().slice(first).map((event) => event.event)).toEqual(['open_camera_reel'])
      await userEvent.click(screen.getByRole('button', { name: 'DELETE' }))
      expect(g.remove).toHaveBeenCalledWith('p-feb')
      await waitFor(() => expect(screen.getAllByRole('button', { name: 'Open photo' })).toHaveLength(1))
      expect(screen.getByText('Storage 1/500 photos taken')).toBeInTheDocument()
      expect(pending().slice(first).map((event) => event.event)).toEqual(['open_camera_reel', 'delete_photo'])
    })

    it('a failed Set as Public flips the switch back', async () => {
      renderPage(gallery(photos, { setPublic: vi.fn(async () => ({ ok: false })) }))
      const menu = await openMenu()
      const toggle = within(menu).getByRole('menuitemcheckbox', { name: 'Set as Public' })
      await userEvent.click(toggle)
      await waitFor(() => expect(toggle).toHaveAttribute('aria-checked', 'false'))
    })

    it('opening another photo\'s menu without a press outside shows that photo\'s visibility', async () => {
      renderPage(gallery(photos))
      await openMenu(0)
      expect(screen.getByRole('menuitemcheckbox', { name: 'Set as Public' })).toHaveAttribute('aria-checked', 'false')
      // A keyboard activation is a click with no mousedown, so the open menu isn't closed first.
      fireEvent.click(screen.getAllByRole('button', { name: 'Photo options' })[1])
      expect(screen.getByRole('menuitemcheckbox', { name: 'Set as Public' })).toHaveAttribute('aria-checked', 'true')
    })

    it('scrolling the grid closes the menu', async () => {
      renderPage(gallery(photos))
      await openMenu()
      fireEvent.scroll(screen.getByLabelText('Photos'))
      expect(screen.queryByRole('menu', { name: 'Photo options' })).toBeNull()
    })

    it('opened from the keyboard, the menu takes the focus, and closing it puts the focus back on its ⋮', async () => {
      renderPage(gallery(photos))
      await loadThumbnails()
      const trigger = screen.getAllByRole('button', { name: 'Photo options' })[0]
      trigger.focus()
      await userEvent.keyboard('{Enter}')
      expect(screen.getByRole('menu', { name: 'Photo options' })).toContainElement(document.activeElement as HTMLElement)
      act(() => {
        dispatchCancelLayer()
      })
      expect(trigger).toHaveFocus()
    })

    it('Cancel closes the menu', async () => {
      renderPage(gallery(photos))
      await openMenu()
      act(() => {
        expect(dispatchCancelLayer()).toBe(true)
      })
      expect(screen.queryByRole('menu', { name: 'Photo options' })).toBeNull()
    })
  })
})

describe('selecting', () => {
  const reelOf = (n: number): GalleryPhoto[] => Array.from({ length: n }, (_, i): GalleryPhoto => ({ id: `r${i}`, url: `https://img/${i}.jpg`, dateTime: FEB }))

  function mountPage(g: GalleryState): ReturnType<typeof render> & { reopen: (open: boolean) => void } {
    const page = (open: boolean): React.JSX.Element => (
      <>
        <GalleryPage gallery={{ ...g, open }} profile={profile} onNavigate={vi.fn()} onJumpIn={vi.fn()} onViewProfile={vi.fn()} />
        <PopupHost />
        <ToastHost />
      </>
    )
    const view = render(page(true))
    return { ...view, reopen: (open) => view.rerender(page(open)) }
  }

  const boxes = (): HTMLInputElement[] => screen.queryAllByRole<HTMLInputElement>('checkbox', { name: /^Select photo/ })
  const press = (name: string): Promise<void> => userEvent.click(screen.getByRole('button', { name }))
  // A thumbnail answers a click once its image has loaded: not in selection mode, which needs no load.
  async function startSelecting(): Promise<void> {
    await loadThumbnails()
    await press('SELECT')
  }
  // The dialog is rendered after the page, so its button is the last of its name.
  const confirmDialog = (label: string): Promise<void> => userEvent.click(screen.getAllByRole('button', { name: label }).at(-1) as HTMLElement)
  const viewport = (): void => {
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(800)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1900)
  }
  const downloads: string[] = []
  beforeEach(() => {
    downloads.length = 0
    URL.createObjectURL = vi.fn(() => 'blob:x')
    URL.revokeObjectURL = vi.fn()
    // jsdom cannot follow the download link
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
      downloads.push(this.download)
    })
    vi.stubGlobal('fetch', vi.fn(async () => ({ ok: true, status: 200, blob: async () => new Blob(['jpeg']) })))
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    vi.restoreAllMocks()
  })

  it('Select shows the action bar with 0 selected, and Download and Delete are disabled', async () => {
    mountPage(gallery(photos))
    await loadThumbnails()
    expect(screen.queryByText('0 selected')).toBeNull()
    await press('SELECT')
    expect(screen.getByText('0 selected')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'DOWNLOAD' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'DELETE' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'SELECT ALL' })).toBeEnabled()
    expect(boxes()).toHaveLength(2)
    expect(screen.queryByRole('button', { name: 'Photo options' })).toBeNull()
  })

  it('has no Select for an empty reel', async () => {
    mountPage(gallery([]))
    expect(await screen.findByText('There are no photos yet')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'SELECT' })).toBeNull()
  })

  it('keeps the Gallery heading and the storage meter while selecting', async () => {
    mountPage(gallery(photos))
    await startSelecting()
    expect(screen.getByRole('heading', { name: 'Gallery' })).toBeInTheDocument()
    expect(screen.getByText('Storage 2/500 photos taken')).toBeInTheDocument()
  })

  it('counts the photos picked, and Download and Delete wake up', async () => {
    mountPage(gallery(photos))
    await startSelecting()
    await userEvent.click(boxes()[0])
    expect(screen.getByText('1 selected')).toBeInTheDocument()
    expect(boxes().map((b) => b.checked)).toEqual([true, false])
    expect(screen.getByRole('button', { name: 'DOWNLOAD' })).toBeEnabled()
    expect(screen.getByRole('button', { name: 'DELETE' })).toBeEnabled()
    await userEvent.click(boxes()[0])
    expect(screen.getByText('0 selected')).toBeInTheDocument()
  })

  it('Cancel leaves selection mode and clears it', async () => {
    mountPage(gallery(photos))
    await startSelecting()
    await userEvent.click(boxes()[1])
    await press('CANCEL')
    expect(boxes()).toHaveLength(0)
    expect(screen.queryByText(/ selected$/)).toBeNull()
    await press('SELECT')
    expect(screen.getByText('0 selected')).toBeInTheDocument()
  })

  it('closing and reopening the gallery clears the selection', async () => {
    const view = mountPage(gallery(photos))
    await startSelecting()
    await userEvent.click(boxes()[0])
    view.reopen(false)
    view.reopen(true)
    await loadThumbnails()
    expect(boxes()).toHaveLength(0)
    expect(screen.getByRole('button', { name: 'SELECT' })).toBeInTheDocument()
  })

  it('does not open the photo viewer for a selected tile', async () => {
    mountPage(gallery(photos))
    await startSelecting()
    await userEvent.click(boxes()[0])
    expect(screen.queryByRole('dialog', { name: 'Photo' })).toBeNull()
  })

  it('Select all loads the remaining pages and selects every photo', async () => {
    viewport()
    const g = gallery(reelOf(230))
    mountPage(g)
    await loadThumbnails()
    expect(g.fetchPage).toHaveBeenCalledTimes(1)
    await press('SELECT')
    await press('SELECT ALL')
    expect(await screen.findByText('230 selected')).toBeInTheDocument()
    expect(vi.mocked(g.fetchPage).mock.calls.map(([offset]) => offset)).toEqual([0, 100, 200])
    expect(screen.getByRole('button', { name: 'DESELECT ALL' })).toBeEnabled()
  })

  it('disables Select all while the pages load', async () => {
    viewport()
    const reel = reelOf(230)
    const held: Array<(page: ReelPage) => void> = []
    const fetchPage = vi.fn((offset: number, limit: number): Promise<ReelPage> => {
      if (offset === 0) return Promise.resolve({ ok: true, photos: reel.slice(0, limit), total: 230, max: 500 })
      return new Promise((resolve) => held.push(resolve))
    })
    mountPage(gallery(reel, { fetchPage }))
    await startSelecting()
    await press('SELECT ALL')
    expect(screen.getByRole('button', { name: 'SELECT ALL' })).toBeDisabled()
    act(() => held[0]({ ok: true, photos: reel.slice(100, 200), total: 230, max: 500 }))
    await waitFor(() => expect(held).toHaveLength(2))
    act(() => held[1]({ ok: true, photos: reel.slice(200), total: 230, max: 500 }))
    expect(await screen.findByText('230 selected')).toBeInTheDocument()
  })

  it('reads SELECT ALL until every photo is picked, then DESELECT ALL, which clears the picks and stays in selection mode', async () => {
    mountPage(gallery(reelOf(3)))
    await startSelecting()
    expect(screen.getByRole('button', { name: 'SELECT ALL' })).toBeInTheDocument()
    await userEvent.click(boxes()[0])
    expect(screen.getByRole('button', { name: 'SELECT ALL' })).toBeInTheDocument()
    await press('SELECT ALL')
    expect(await screen.findByText('3 selected')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'SELECT ALL' })).toBeNull()
    await press('DESELECT ALL')
    expect(screen.getByText('0 selected')).toBeInTheDocument()
    expect(boxes().map((b) => b.checked)).toEqual([false, false, false])
    expect(screen.getByRole('button', { name: 'DOWNLOAD' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'SELECT ALL' })).toBeInTheDocument()
  })

  it('goes back to SELECT ALL when one photo is deselected', async () => {
    mountPage(gallery(reelOf(3)))
    await startSelecting()
    await press('SELECT ALL')
    await screen.findByRole('button', { name: 'DESELECT ALL' })
    await userEvent.click(boxes()[1])
    expect(screen.getByText('2 selected')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'SELECT ALL' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'DESELECT ALL' })).toBeNull()
  })

  it('keeps reading SELECT ALL while photos are left to load, even with every held photo picked', async () => {
    const reel = reelOf(150)
    // The second page never lands.
    const fetchPage = vi.fn((offset: number, limit: number): Promise<ReelPage> =>
      offset === 0 ? Promise.resolve({ ok: true, photos: reel.slice(0, limit), total: 150, max: 500 }) : new Promise(() => {})
    )
    mountPage(gallery(reel, { fetchPage }))
    await startSelecting()
    for (const box of boxes()) fireEvent.click(box)
    expect(screen.getByText('100 selected')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'SELECT ALL' })).toBeInTheDocument()
    // 100 clicks, each one a render of the 100 photos
  }, 20_000)

  it('Select all with a failed page selects nothing and says so', async () => {
    viewport()
    const reel = reelOf(230)
    const fetchPage = vi.fn(async (offset: number, limit: number): Promise<ReelPage> =>
      offset === 0 ? { ok: true, photos: reel.slice(0, limit), total: 230, max: 500 } : { ok: false, photos: [], total: 0, max: 0 }
    )
    mountPage(gallery(reel, { fetchPage }))
    await startSelecting()
    await userEvent.click(boxes()[0])
    await press('SELECT ALL')
    expect(await screen.findByText("Couldn't load all your photos. Please try again!")).toBeInTheDocument()
    // The selection is as it was, and the grid offers to load the page again.
    expect(screen.getByText('1 selected')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'RETRY' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'SELECT ALL' })).toBeEnabled()
  })

  it('Delete asks once with the batch wording, then the photos disappear before the service answers', async () => {
    const g = gallery(reelOf(5))
    const answers: Array<() => void> = []
    vi.mocked(g.remove).mockImplementation(() => new Promise((resolve) => answers.push(() => resolve({ ok: true, current: 3, max: 500 }))))
    mountPage(g)
    await startSelecting()
    await userEvent.click(boxes()[1])
    await userEvent.click(boxes()[3])
    await press('DELETE')
    expect(screen.getByText('Are you sure you want to permanently delete 2 photos?')).toBeInTheDocument()
    expect(g.remove).not.toHaveBeenCalled()
    await confirmDialog('DELETE')
    await waitFor(() => expect(g.remove).toHaveBeenCalledTimes(2))
    expect(vi.mocked(g.remove).mock.calls.map(([id]) => id)).toEqual(['r1', 'r3'])
    // Both are gone from the grid, and from the meter, with nothing answered yet.
    expect(boxes()).toHaveLength(3)
    expect(screen.getByText('Storage 3/500 photos taken')).toBeInTheDocument()
    expect(screen.getByText('Deleting 0 of 2')).toBeInTheDocument()
    expect(screen.queryByText('Are you sure you want to permanently delete 2 photos?')).toBeNull()
    await act(async () => answers.forEach((answer) => answer()))
    expect(await screen.findByText('2 photos successfully deleted')).toBeInTheDocument()
  })

  it('Cancel on the question deletes nothing', async () => {
    const g = gallery(reelOf(3))
    mountPage(g)
    await startSelecting()
    await userEvent.click(boxes()[0])
    await press('DELETE')
    await confirmDialog('CANCEL')
    expect(g.remove).not.toHaveBeenCalled()
    expect(boxes()).toHaveLength(3)
    expect(screen.getByText('1 selected')).toBeInTheDocument()
  })

  it("after a full success selection mode ends, and the storage shows the service's count", async () => {
    const g = gallery(reelOf(5))
    // Answered in the order they were asked: the lowest count is the last state.
    let left = 12
    vi.mocked(g.remove).mockImplementation(async () => ({ ok: true, current: left--, max: 500 }))
    mountPage(g)
    await startSelecting()
    await userEvent.click(boxes()[0])
    await userEvent.click(boxes()[1])
    await press('DELETE')
    await confirmDialog('DELETE')
    expect(await screen.findByText('2 photos successfully deleted')).toBeInTheDocument()
    expect(boxes()).toHaveLength(0)
    expect(screen.getByRole('button', { name: 'SELECT' })).toBeInTheDocument()
    expect(screen.getByText('Storage 11/500 photos taken')).toBeInTheDocument()
  })

  it('photos whose delete failed come back selected, and Try again deletes them without asking again', async () => {
    const g = gallery(reelOf(4))
    let tries = 0
    vi.mocked(g.remove).mockImplementation(async (id) => {
      if (id === 'r2' && tries++ === 0) return { ok: false }
      return { ok: true, current: 3, max: 500 }
    })
    mountPage(g)
    await startSelecting()
    await userEvent.click(boxes()[1])
    await userEvent.click(boxes()[2])
    await press('DELETE')
    await confirmDialog('DELETE')
    expect(await screen.findByText("1 photo couldn't be deleted.")).toBeInTheDocument()
    // r1 is gone; r2 is back where it was, selected, and the bar counts it.
    expect(boxes().map((b) => b.checked)).toEqual([false, true, false])
    expect(screen.getByText('1 selected')).toBeInTheDocument()
    expect(screen.getByText('Storage 3/500 photos taken')).toBeInTheDocument()
    await press('Try again')
    expect(await screen.findByText('Photo successfully deleted')).toBeInTheDocument()
    expect(vi.mocked(g.remove).mock.calls.map(([id]) => id)).toEqual(['r1', 'r2', 'r2'])
    expect(screen.queryByText(/permanently delete/)).toBeNull()
    expect(boxes()).toHaveLength(0)
    expect(screen.getByRole('button', { name: 'SELECT' })).toBeInTheDocument()
  })

  it('Download keeps the selection', async () => {
    mountPage(gallery(reelOf(3)))
    await startSelecting()
    await userEvent.click(boxes()[0])
    await userEvent.click(boxes()[2])
    await press('DOWNLOAD')
    expect(await screen.findByText('2 photos successfully downloaded')).toBeInTheDocument()
    expect(downloads).toHaveLength(1)
    expect(downloads[0]).toMatch(/^decentraland-photos-\d{4}-\d{2}-\d{2}\.zip$/)
    expect(screen.getByText('2 selected')).toBeInTheDocument()
    expect(boxes().map((b) => b.checked)).toEqual([true, false, true])
  })

  it('downloads one selected photo as a single file', async () => {
    mountPage(gallery(photos))
    await startSelecting()
    await userEvent.click(boxes()[1])
    await press('DOWNLOAD')
    expect(await screen.findByText('Photo successfully downloaded')).toBeInTheDocument()
    expect(downloads).toEqual(['jan.jpg'])
    expect(vi.mocked(fetch).mock.calls.map(([url]) => url)).toEqual(['https://img/jan.jpg'])
  })

  it('over 300 selected photos asks before building the zip', async () => {
    viewport()
    mountPage(gallery(reelOf(301)))
    await loadThumbnails()
    await press('SELECT')
    await press('SELECT ALL')
    expect(await screen.findByText('301 selected')).toBeInTheDocument()
    await press('DOWNLOAD')
    expect(screen.getByText('Download 301 photos?')).toBeInTheDocument()
    await confirmDialog('CANCEL')
    expect(fetch).not.toHaveBeenCalled()
    await press('DOWNLOAD')
    await confirmDialog('DOWNLOAD')
    expect(await screen.findByText('301 photos successfully downloaded', undefined, { timeout: 10_000 })).toBeInTheDocument()
  })

  it('does not ask for 300 photos or fewer', async () => {
    viewport()
    mountPage(gallery(reelOf(300)))
    await loadThumbnails()
    await press('SELECT')
    await press('SELECT ALL')
    expect(await screen.findByText('300 selected')).toBeInTheDocument()
    await press('DOWNLOAD')
    expect(screen.queryByText(/^Download \d+ photos\?$/)).toBeNull()
    expect(await screen.findByText('300 photos successfully downloaded', undefined, { timeout: 10_000 })).toBeInTheDocument()
  })

  it('Download and Delete are disabled while a batch runs', async () => {
    const g = gallery(reelOf(3))
    let answer: () => void = () => {}
    vi.mocked(g.remove).mockImplementation(() => new Promise((resolve) => (answer = () => resolve({ ok: true, current: 2, max: 500 }))))
    mountPage(g)
    await startSelecting()
    await userEvent.click(boxes()[0])
    await press('DELETE')
    await confirmDialog('DELETE')
    await waitFor(() => expect(g.remove).toHaveBeenCalled())
    // Picking and cancelling still work meanwhile.
    await userEvent.click(boxes()[0])
    expect(screen.getByText('1 selected')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'DOWNLOAD' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'DELETE' })).toBeDisabled()
    // Reading the rest of the reel waits for the batch too.
    expect(screen.getByRole('button', { name: 'SELECT ALL' })).toBeDisabled()
    await act(async () => answer())
    await waitFor(() => expect(screen.getByRole('button', { name: 'DELETE' })).toBeEnabled())
    expect(screen.getByRole('button', { name: 'DOWNLOAD' })).toBeEnabled()
    expect(screen.getByRole('button', { name: 'SELECT ALL' })).toBeEnabled()
  })

  it('says nothing about a failed load when the Gallery is closed during Select all', async () => {
    viewport()
    const reel = reelOf(230)
    const held: Array<(page: ReelPage) => void> = []
    const fetchPage = vi.fn((offset: number, limit: number): Promise<ReelPage> => {
      if (offset === 0) return Promise.resolve({ ok: true, photos: reel.slice(0, limit), total: 230, max: 500 })
      return new Promise((resolve) => held.push(resolve))
    })
    const view = mountPage(gallery(reel, { fetchPage }))
    await startSelecting()
    await press('SELECT ALL')
    await waitFor(() => expect(held).toHaveLength(1))
    view.reopen(false)
    act(() => held[0]({ ok: false, photos: [], total: 0, max: 0 }))
    await act(async () => {})
    expect(screen.queryByText("Couldn't load all your photos. Please try again!")).toBeNull()
    // Opened again, it starts clean.
    view.reopen(true)
    await loadThumbnails()
    expect(boxes()).toHaveLength(0)
    expect(screen.queryByText("Couldn't load all your photos. Please try again!")).toBeNull()
  })

  it("says nothing about a failed load when the lobby's Gallery unmounts during Select all", async () => {
    viewport()
    const reel = reelOf(230)
    const held: Array<(page: ReelPage) => void> = []
    const fetchPage = vi.fn((offset: number, limit: number): Promise<ReelPage> => {
      if (offset === 0) return Promise.resolve({ ok: true, photos: reel.slice(0, limit), total: 230, max: 500 })
      return new Promise((resolve) => held.push(resolve))
    })
    // Toasts in a root of their own, which outlives the Gallery.
    render(<ToastHost />)
    const page = render(
      <GalleryPage gallery={gallery(reel, { fetchPage })} profile={profile} onNavigate={vi.fn()} onJumpIn={vi.fn()} compact={{ onTravel: vi.fn() }} />
    )
    await loadThumbnails()
    await press('SELECT')
    await press('SELECT ALL')
    await waitFor(() => expect(held).toHaveLength(1))
    page.unmount()
    act(() => held[0]({ ok: false, photos: [], total: 0, max: 0 }))
    await act(async () => {})
    expect(screen.queryByText("Couldn't load all your photos. Please try again!")).toBeNull()
  })

  it('the storage meter is the reel less the photos being deleted when the Gallery is reopened mid-batch, and the whole reel again if they all fail', async () => {
    const g = gallery(reelOf(5))
    const answers: Array<(ok: boolean) => void> = []
    vi.mocked(g.remove).mockImplementation(() => new Promise((resolve) => answers.push((ok) => resolve(ok ? { ok: true, current: 3, max: 500 } : { ok: false }))))
    const view = mountPage(g)
    await startSelecting()
    await userEvent.click(boxes()[1])
    await userEvent.click(boxes()[3])
    await press('DELETE')
    await confirmDialog('DELETE')
    await waitFor(() => expect(g.remove).toHaveBeenCalledTimes(2))
    view.reopen(false)
    view.reopen(true)
    // The service has not answered, so the fresh read still lists them: they stay hidden.
    expect(await screen.findByText('Storage 3/500 photos taken')).toBeInTheDocument()
    expect(screen.queryByText('Storage 0/500 photos taken')).toBeNull()
    await act(async () => answers.forEach((answer) => answer(false)))
    expect(await screen.findByText('Storage 5/500 photos taken')).toBeInTheDocument()
    await waitFor(() => expect(screen.getAllByRole('button', { name: 'Open photo' })).toHaveLength(5))
  })

  it('takes the Try again toast down when the Gallery closes', async () => {
    const g = gallery(reelOf(3))
    vi.mocked(g.remove).mockImplementation(async () => ({ ok: false }))
    const view = mountPage(g)
    await startSelecting()
    await userEvent.click(boxes()[0])
    await press('DELETE')
    await confirmDialog('DELETE')
    expect(await screen.findByText("1 photo couldn't be deleted.")).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Try again' })).toBeInTheDocument()
    view.reopen(false)
    expect(screen.queryByText("1 photo couldn't be deleted.")).toBeNull()
  })

  it("takes the Try again toast down when the lobby's Gallery unmounts", async () => {
    const g = gallery(reelOf(3))
    vi.mocked(g.remove).mockImplementation(async () => ({ ok: false }))
    const page = render(<GalleryPage gallery={g} profile={profile} onNavigate={vi.fn()} onJumpIn={vi.fn()} compact={{ onTravel: vi.fn() }} />)
    // The dialogs and toasts are in a root of their own, after the page, which outlives it.
    render(
      <>
        <PopupHost />
        <ToastHost />
      </>
    )
    await loadThumbnails()
    await press('SELECT')
    await userEvent.click(boxes()[0])
    await press('DELETE')
    await confirmDialog('DELETE')
    expect(await screen.findByText("1 photo couldn't be deleted.")).toBeInTheDocument()
    page.unmount()
    expect(screen.queryByText("1 photo couldn't be deleted.")).toBeNull()
  })

  it("a lobby Gallery reopened mid-batch keeps the photos still being deleted out of view, and shows a failed one again", async () => {
    const g = gallery(reelOf(3))
    let answer: (ok: boolean) => void = () => {}
    vi.mocked(g.remove).mockImplementation(() => new Promise((resolve) => (answer = (ok) => resolve(ok ? { ok: true, current: 2, max: 500 } : { ok: false }))))
    const lobby = (): React.JSX.Element => <GalleryPage gallery={g} profile={profile} onNavigate={vi.fn()} onJumpIn={vi.fn()} compact={{ onTravel: vi.fn() }} />
    const first = render(lobby())
    render(
      <>
        <PopupHost />
        <ToastHost />
      </>
    )
    await loadThumbnails()
    await press('SELECT')
    await userEvent.click(boxes()[0])
    await press('DELETE')
    await confirmDialog('DELETE')
    await waitFor(() => expect(g.remove).toHaveBeenCalledWith('r0'))
    first.unmount()

    // The service still lists r0 and counts it: the reopened Gallery leaves it out all the same.
    const second = render(lobby())
    expect(await screen.findByText('Storage 2/500 photos taken')).toBeInTheDocument()
    expect(await loadThumbnails()).toHaveLength(2)

    await act(async () => answer(false))
    await waitFor(() => expect(screen.getByText('Storage 3/500 photos taken')).toBeInTheDocument())
    await waitFor(() => expect(screen.getAllByRole('button', { name: 'Open photo' })).toHaveLength(3))
    second.unmount()
  })

  it('a batch that ends after the Gallery closed reports its failures with no Try again', async () => {
    const g = gallery(reelOf(3))
    let answer: () => void = () => {}
    vi.mocked(g.remove).mockImplementation(() => new Promise((resolve) => (answer = () => resolve({ ok: false }))))
    const view = mountPage(g)
    await startSelecting()
    await userEvent.click(boxes()[0])
    await press('DELETE')
    await confirmDialog('DELETE')
    await waitFor(() => expect(g.remove).toHaveBeenCalled())
    view.reopen(false)
    await act(async () => answer())
    expect(await screen.findByText("1 photo couldn't be deleted.")).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Try again' })).toBeNull()
    expect(screen.getByRole('button', { name: 'Dismiss' })).toBeInTheDocument()
  })
})
