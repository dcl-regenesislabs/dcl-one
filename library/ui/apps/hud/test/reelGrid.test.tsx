import { describe, it, expect, vi, afterEach } from 'vitest'
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { anchoredMenuPosition } from '../design'
import { ReelGrid, buildReelRows, reelPickLabel, type ReelGridLayout } from '../features/gallery/ReelGrid'
import { reelFileName, shareToXUrl } from '../features/gallery/reelActions'
import { serviceUrl } from '@hud-host'
import type { GalleryPhoto } from '@explorer-core/engine/protocol'

const LAYOUT: ReelGridLayout = {
  columns: 6,
  tileWidth: 306,
  tileHeight: 230,
  groupByMonth: true,
  paddingTop: 30,
  paddingBottom: 30,
  paddingLeft: 30,
  monthSpacing: 20
}
const FEB = '1707000000'
const JAN = '1704600000'
const reel = (n: number, dateTime = FEB): GalleryPhoto[] => Array.from({ length: n }, (_, i) => ({ id: `r${i}`, url: `https://img/${i}.jpg`, dateTime }))

describe('AnchoredMenu placement', () => {
  const size = { width: 220, height: 207 }
  const screenSize = { width: 1920, height: 1080 }

  it('opens 11 right of the anchor with its top 18 above it', () => {
    expect(anchoredMenuPosition({ x: 500, y: 400 }, size, screenSize)).toEqual({ left: 511, top: 382 })
  })

  it('flips to the left near the right edge and above near the bottom', () => {
    expect(anchoredMenuPosition({ x: 1800, y: 1000 }, size, screenSize)).toEqual({ left: 1800 - 11 - 220, top: 1000 + 18 - 207 })
  })

  it('clamps to the screen when flipping is not enough', () => {
    expect(anchoredMenuPosition({ x: 100, y: 5 }, size, { width: 250, height: 1080 })).toEqual({ left: 0, top: 0 })
  })
})

describe('reel rows', () => {
  it('pads, heads each month, and spaces rows 4, months 20 and the last row 0', () => {
    const photos = [...reel(7, FEB), ...reel(2, JAN).map((p) => ({ ...p, id: `j${p.id}` }))]
    const { rows, height } = buildReelRows(photos, LAYOUT, 230)
    expect(rows.map((r) => [r.kind, r.height])).toEqual([
      ['padding', 30],
      ['header', 42],
      ['thumbs', 234],
      ['thumbs', 250],
      ['header', 42],
      ['thumbs', 230],
      ['padding', 30]
    ])
    expect(height).toBe(30 + 42 + 234 + 250 + 42 + 230 + 30)
  })

  it('without month grouping is one section with no header', () => {
    const { rows } = buildReelRows(reel(5), { ...LAYOUT, columns: 4, groupByMonth: false }, 201)
    expect(rows.filter((r) => r.kind === 'header')).toHaveLength(0)
    expect(rows.filter((r) => r.kind === 'thumbs').map((r) => r.height)).toEqual([205, 201])
  })
})

describe('ReelGrid virtualization', () => {
  afterEach(() => vi.restoreAllMocks())

  it('mounts only the rows near the viewport, and reports the last photo on screen', () => {
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(800)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1900)
    const onVisibleIndex = vi.fn()
    render(<ReelGrid photos={reel(600)} layout={LAYOUT} menu={null} onOpen={vi.fn()} onVisibleIndex={onVisibleIndex} />)
    const tiles = screen.getAllByRole('button', { name: 'Open photo' })
    // 800 px of viewport + 600 overscan: 6 rows of 234 at most, out of 100.
    expect(tiles.length).toBeLessThanOrEqual(6 * 7)
    expect(tiles.length).toBeGreaterThan(0)
    // Rows 1-4 start within 800 px (30 + 42 + 3 x 234 = 774): photos 0-23.
    expect(onVisibleIndex).toHaveBeenLastCalledWith(23)
  })
})

describe('the tiles, the edge fade and the menu width', () => {
  afterEach(() => vi.restoreAllMocks())

  it("draws each thumbnail as the HUD's tile, in the grid and in selection mode", () => {
    // The photo frame is the element that reports its image as loading.
    const tiles = '[aria-busy][data-appearance="hud"]'
    const view = render(<ReelGrid photos={reel(2)} layout={LAYOUT} menu={null} onOpen={vi.fn()} onVisibleIndex={vi.fn()} />)
    expect(view.container.querySelectorAll(tiles)).toHaveLength(2)
    view.rerender(<ReelGrid photos={reel(2)} layout={LAYOUT} menu={null} onOpen={vi.fn()} onVisibleIndex={vi.fn()} selection={{ picked: new Set(), onToggle: vi.fn() }} />)
    expect(view.container.querySelectorAll(tiles)).toHaveLength(2)
  })

  it('fades the scroller at its edges only where the layout asks for it', () => {
    const view = render(<ReelGrid photos={reel(2)} layout={LAYOUT} menu={null} onOpen={vi.fn()} onVisibleIndex={vi.fn()} aria-label="Photos" />)
    expect(screen.getByLabelText('Photos').style.getPropertyValue('--edge-fade')).toBe('')
    view.rerender(<ReelGrid photos={reel(2)} layout={{ ...LAYOUT, edgeFade: 50 }} menu={null} onOpen={vi.fn()} onVisibleIndex={vi.fn()} aria-label="Photos" />)
    expect(screen.getByLabelText('Photos').style.getPropertyValue('--edge-fade')).toBe('50px')
  })

  it('marks the scroller as faded only with an edge fade', () => {
    const view = render(<ReelGrid photos={reel(2)} layout={LAYOUT} menu={null} onOpen={vi.fn()} onVisibleIndex={vi.fn()} aria-label="Photos" />)
    expect(screen.getByLabelText('Photos').className).not.toContain('fade')
    view.rerender(<ReelGrid photos={reel(2)} layout={{ ...LAYOUT, edgeFade: 50 }} menu={null} onOpen={vi.fn()} onVisibleIndex={vi.fn()} aria-label="Photos" />)
    expect(screen.getByLabelText('Photos').className).toContain('fade')
  })

  it("draws the shared scroll handle in place of the browser's scrollbar only where the layout asks for it", () => {
    const handle = '[data-tone="solid"][data-axis]'
    const view = render(<ReelGrid photos={reel(2)} layout={LAYOUT} menu={null} onOpen={vi.fn()} onVisibleIndex={vi.fn()} aria-label="Photos" />)
    expect(screen.getByLabelText('Photos').className).not.toContain('bare')
    expect(view.container.querySelector(handle)).toBeNull()
    view.rerender(<ReelGrid photos={reel(2)} layout={{ ...LAYOUT, scrollThumb: true }} menu={null} onOpen={vi.fn()} onVisibleIndex={vi.fn()} aria-label="Photos" />)
    expect(screen.getByLabelText('Photos').className).toContain('bare')
    expect(view.container.querySelector(handle)).not.toBeNull()
  })

  it('draws the rimmed handle with the class the layout places it by', () => {
    const view = render(<ReelGrid photos={reel(2)} layout={{ ...LAYOUT, scrollThumb: 'outline', thumbClassName: 'placed' }} menu={null} onOpen={vi.fn()} onVisibleIndex={vi.fn()} aria-label="Photos" />)
    expect(screen.getByLabelText('Photos').className).toContain('bare')
    expect(view.container.querySelector('[data-tone="solid"]')).toBeNull()
    expect(view.container.querySelector('.placed[data-tone="outline"][data-axis]')).not.toBeNull()
  })

  it('opens the photo menu 186 wide', async () => {
    render(<ReelGrid photos={reel(1)} layout={LAYOUT} menu={{ showDelete: true, onSetPublic: vi.fn(async () => true) }} onOpen={vi.fn()} onVisibleIndex={vi.fn()} />)
    fireEvent.load(screen.getByRole('button', { name: 'Open photo' }).querySelector('img') as HTMLImageElement)
    await userEvent.click(screen.getByRole('button', { name: 'Photo options' }))
    expect(screen.getByRole('menu', { name: 'Photo options' }).style.getPropertyValue('--menu-width')).toBe('186px')
  })
})

describe('the photo menu', () => {
  afterEach(() => vi.restoreAllMocks())

  it('opened from the keyboard, the photo menu focuses the Set as Public row, and the arrows leave it and come back', async () => {
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(800)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1900)
    render(<ReelGrid photos={reel(3)} layout={LAYOUT} menu={{ showDelete: true, onSetPublic: vi.fn(async () => true) }} onOpen={vi.fn()} onVisibleIndex={vi.fn()} />)
    for (const b of screen.getAllByRole('button', { name: 'Open photo' })) fireEvent.load(b.querySelector('img') as HTMLImageElement)
    const trigger = screen.getAllByRole('button', { name: 'Photo options' })[0]
    trigger.focus()
    await userEvent.keyboard('{Enter}')
    const control = screen.getByRole('menuitemcheckbox', { name: 'Set as Public' })
    await waitFor(() => expect(control).toHaveFocus())
    await userEvent.keyboard('{ArrowDown}')
    expect(control).not.toHaveFocus()
    await userEvent.keyboard('{ArrowUp}')
    expect(control).toHaveFocus()
  })

  it('opened with the pointer, the photo menu and its ⋮ keep no focus for a later key press to ring', async () => {
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(800)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1900)
    render(<ReelGrid photos={reel(3)} layout={LAYOUT} menu={{ showDelete: true, onSetPublic: vi.fn(async () => true) }} onOpen={vi.fn()} onVisibleIndex={vi.fn()} />)
    for (const b of screen.getAllByRole('button', { name: 'Open photo' })) fireEvent.load(b.querySelector('img') as HTMLImageElement)
    const trigger = screen.getAllByRole('button', { name: 'Photo options' })[0]
    await userEvent.click(trigger)
    expect(screen.getByRole('menu', { name: 'Photo options' })).toBeInTheDocument()
    expect(document.body).toHaveFocus()
  })

  it("shows the photo's value again after the writes it asked for are refused", async () => {
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(800)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1900)
    const settle: Array<(ok: boolean) => void> = []
    const onSetPublic = vi.fn(() => new Promise<boolean>((r) => settle.push(r)))
    render(<ReelGrid photos={reel(3)} layout={LAYOUT} menu={{ showDelete: false, onSetPublic }} onOpen={vi.fn()} onVisibleIndex={vi.fn()} />)
    for (const b of screen.getAllByRole('button', { name: 'Open photo' })) fireEvent.load(b.querySelector('img') as HTMLImageElement)
    await userEvent.click(screen.getAllByRole('button', { name: 'Photo options' })[0])
    const toggle = screen.getByRole('menuitemcheckbox', { name: 'Set as Public' })
    expect(toggle).toHaveAttribute('aria-checked', 'false')
    await userEvent.click(toggle)
    await userEvent.click(toggle)
    expect(onSetPublic.mock.calls.map((c) => (c as unknown[])[1])).toEqual([true, false])
    await act(async () => settle[0](false))
    await act(async () => settle[1](false))
    expect(toggle).toHaveAttribute('aria-checked', 'false')
  })

  it('goes back when a write is refused', async () => {
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(800)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1900)
    const onSetPublic = vi.fn(async () => false)
    render(<ReelGrid photos={reel(3)} layout={LAYOUT} menu={{ showDelete: false, onSetPublic }} onOpen={vi.fn()} onVisibleIndex={vi.fn()} />)
    for (const b of screen.getAllByRole('button', { name: 'Open photo' })) fireEvent.load(b.querySelector('img') as HTMLImageElement)
    await userEvent.click(screen.getAllByRole('button', { name: 'Photo options' })[0])
    const toggle = screen.getByRole('menuitemcheckbox', { name: 'Set as Public' })
    await userEvent.click(toggle)
    await act(async () => {})
    expect(toggle).toHaveAttribute('aria-checked', 'false')
  })
})

describe('reel actions', () => {
  it('names a download after the image url\'s last segment', () => {
    expect(reelFileName('https://cdn.example/images/abc%20def.jpg?x=1')).toBe('abc def.jpg')
  })

  it('shares to the X post intent with the reel page', () => {
    const url = new URL(shareToXUrl('r1'))
    expect(url.origin + url.pathname).toBe('https://x.com/intent/post')
    expect(url.searchParams.get('text')).toBe('Happening right now in @decentraland.\n\nCome hang out 👋\n\n')
    expect(url.searchParams.get('url')).toBe(`${serviceUrl('reels')}/r1`)
  })
})

describe('selection mode', () => {
  afterEach(() => vi.restoreAllMocks())
  const menu = { showDelete: true, onSetPublic: vi.fn(async () => true) }
  const viewport = (): void => {
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(800)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1900)
  }

  it('makes each thumbnail a checkbox, with no Open photo or Photo options control', () => {
    const photos = reel(3)
    render(<ReelGrid photos={photos} layout={LAYOUT} menu={menu} onOpen={vi.fn()} onVisibleIndex={vi.fn()} selection={{ picked: new Set(), onToggle: vi.fn() }} />)
    expect(screen.getAllByRole('checkbox', { name: /^Select photo/ })).toHaveLength(3)
    expect(screen.queryByRole('button', { name: 'Open photo' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Photo options' })).toBeNull()
  })

  it('names each checkbox by when its photo was taken, so a screen reader can tell them apart', () => {
    const at = new Date(2026, 11, 3, 14, 5)
    expect(reelPickLabel(String(at.getTime()))).toBe('Select photo from December 3, 2026 at 2:05 PM')
    expect(reelPickLabel('not a date')).toBe('Select photo')
  })

  it('toggles a photo by a click on its tile, and a picked tile is checked', async () => {
    const photos = reel(3)
    const onToggle = vi.fn()
    const onOpen = vi.fn()
    render(<ReelGrid photos={photos} layout={LAYOUT} menu={menu} onOpen={onOpen} onVisibleIndex={vi.fn()} selection={{ picked: new Set(['r1']), onToggle }} />)
    const boxes = screen.getAllByRole('checkbox', { name: /^Select photo/ })
    expect(boxes.map((b) => (b as HTMLInputElement).checked)).toEqual([false, true, false])
    // The photo itself, not the box, is what is clicked.
    await userEvent.click(boxes[2].closest('label')!.querySelector('img') as HTMLImageElement)
    expect(onToggle).toHaveBeenCalledTimes(1)
    expect(onToggle).toHaveBeenCalledWith(photos[2])
    expect(onOpen).not.toHaveBeenCalled()
  })

  it('toggles from the keyboard', async () => {
    const photos = reel(2)
    const onToggle = vi.fn()
    render(<ReelGrid photos={photos} layout={LAYOUT} menu={null} onOpen={vi.fn()} onVisibleIndex={vi.fn()} selection={{ picked: new Set(), onToggle }} />)
    screen.getAllByRole('checkbox', { name: /^Select photo/ })[1].focus()
    await userEvent.keyboard(' ')
    expect(onToggle).toHaveBeenCalledWith(photos[1])
  })

  it('can select a thumbnail that has not loaded, or that failed to', async () => {
    const photos = reel(2)
    const onToggle = vi.fn()
    render(<ReelGrid photos={photos} layout={LAYOUT} menu={null} onOpen={vi.fn()} onVisibleIndex={vi.fn()} selection={{ picked: new Set(), onToggle }} />)
    const boxes = screen.getAllByRole('checkbox', { name: /^Select photo/ })
    fireEvent.error(boxes[1].closest('label')!.querySelector('img') as HTMLImageElement)
    await userEvent.click(boxes[0])
    await userEvent.click(boxes[1])
    expect(onToggle.mock.calls.map((c) => (c[0] as GalleryPhoto).id)).toEqual(['r0', 'r1'])
  })

  it('without a selection the grid is as before: no checkbox', () => {
    render(<ReelGrid photos={reel(3)} layout={LAYOUT} menu={menu} onOpen={vi.fn()} onVisibleIndex={vi.fn()} />)
    expect(screen.queryByRole('checkbox')).toBeNull()
    expect(screen.getAllByRole('button', { name: 'Open photo' })).toHaveLength(3)
  })

  it('closes an open photo menu when selecting starts', async () => {
    viewport()
    const photos = reel(3)
    const grid = (selection?: { picked: ReadonlySet<string>; onToggle: () => void }): React.JSX.Element => (
      <ReelGrid photos={photos} layout={LAYOUT} menu={menu} onOpen={vi.fn()} onVisibleIndex={vi.fn()} selection={selection} />
    )
    const view = render(grid())
    for (const b of screen.getAllByRole('button', { name: 'Open photo' })) fireEvent.load(b.querySelector('img') as HTMLImageElement)
    await userEvent.click(screen.getAllByRole('button', { name: 'Photo options' })[0])
    expect(screen.getByRole('menu', { name: 'Photo options' })).toBeInTheDocument()
    view.rerender(grid({ picked: new Set(), onToggle: vi.fn() }))
    expect(screen.queryByRole('menu', { name: 'Photo options' })).toBeNull()
  })

  it('keeps a photo selected after its row scrolls away and back', () => {
    viewport()
    const photos = reel(600)
    render(<ReelGrid photos={photos} layout={LAYOUT} menu={null} onOpen={vi.fn()} onVisibleIndex={vi.fn()} selection={{ picked: new Set(['r0']), onToggle: vi.fn() }} aria-label="Photos" />)
    const scroller = screen.getByLabelText('Photos')
    const scrollTo = (top: number): void => {
      Object.defineProperty(scroller, 'scrollTop', { value: top, configurable: true, writable: true })
      fireEvent.scroll(scroller)
    }
    const first = (): HTMLInputElement | undefined => screen.getAllByRole<HTMLInputElement>('checkbox', { name: /^Select photo/ })[0]
    expect(first()?.checked).toBe(true)
    scrollTo(10_000)
    // The first row is gone; whatever is mounted now was not picked.
    expect(first()?.checked).toBe(false)
    scrollTo(0)
    expect(first()?.checked).toBe(true)
  })
})
