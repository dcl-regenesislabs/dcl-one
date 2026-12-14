// The purchase dialog's avatar window (shell/shop/purchaseAvatar) as the shop overlay draws it: what it asks the app
// for, when it opens the dialog over the engine's picture, the hint at the avatar's feet, and STOP / PLAY for an emote.
import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { act, fireEvent, screen, waitFor } from '@testing-library/react'
import { SHOP_PREVIEW_EVENT, SHOP_PREVIEW_INPUT, type ShopPreviewEvent, type ShopPreviewInput, type ShopPreviewState } from '@dcl/one-ui/apps/shop/purchasePreview'
import { createShopOverlay } from '../shell/shop/overlay'
import { ANSWER_TIMEOUT_MS, type ShopPreviewLink } from '../shell/shop/purchaseAvatar'

const URN = 'urn:decentraland:matic:collections-v2:0xabc:1'
const hat = { name: "Santa's Hat", creator: 'Aurora', rarity: 'mythic', credits: 13, urn: URN, category: 'hat' }
const emote = { ...hat, name: 'Backflip', category: 'emote' }
const WINDOW = { x: 100, y: 200, width: 283, height: 456 }

function link(): ShopPreviewLink & { posted: Array<ShopPreviewEvent | ShopPreviewInput>; answer: (state: ShopPreviewState) => void } {
  const listeners = new Set<(state: ShopPreviewState) => void>()
  const posted: Array<ShopPreviewEvent | ShopPreviewInput> = []
  return {
    posted,
    post: (event) => void posted.push(event),
    listen: (listener) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    answer: (state) => act(() => listeners.forEach((listener) => listener(state)))
  }
}
const asks = (l: ReturnType<typeof link>) => l.posted.filter((e): e is ShopPreviewEvent => e.type === SHOP_PREVIEW_EVENT)
const opened = (l: ReturnType<typeof link>) => asks(l).at(-1)?.open
const hands = (l: ReturnType<typeof link>) => l.posted.flatMap((e) => (e.type === SHOP_PREVIEW_INPUT ? [e] : []))
const overlayRoot = () => document.querySelector<HTMLElement>('[data-shell-dialog]')!
const dialogRoot = () => document.querySelector<HTMLElement>('[data-shell-dialog-layers]')!
const HINT = 'Drag to rotate · Scroll to zoom'
const hint = () => screen.queryByText(HINT)
/** STOP / PLAY's paint, above the cut (the button itself is in the dialog, in the cut). */
const stopPaint = (label = 'Stop') => screen.getByText(label, { selector: 'span' })

/**
 * The cut is the window alone, rounded by 12px, read back point by point (not rebuilt with the code under test): the
 * whole page, then the window's outline, every point of it on the window's edge or one of its corner arcs, and nothing
 * after. A box kept back in the window (the dialog drawn there again) would add points inside it.
 */
function expectBareWindow(clip: string, w = WINDOW, radius = 12): void {
  const inner = /^polygon\(evenodd, (.*)\)$/.exec(clip)?.[1]
  expect(inner).toBeDefined()
  const points = inner!.split(', ')
  expect(points.slice(0, 5)).toEqual(['0 0', '100% 0', '100% 100%', '0 100%', '0 0'])
  expect(points.at(-1)).toBe('0 0')
  const outline = points.slice(5, -1).map((point) => point.split(' ').map((v) => parseFloat(v)))
  expect(outline.at(-1)).toEqual(outline[0])
  const xs = outline.map(([x]) => x!)
  const ys = outline.map(([, y]) => y!)
  expect([Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)]).toEqual([w.x, w.x + w.width, w.y, w.y + w.height])
  for (const [x, y] of outline) {
    // the nearest point of the window shrunk by the radius: an outline point is exactly the radius away from it
    const cx = Math.min(Math.max(x!, w.x + radius), w.x + w.width - radius)
    const cy = Math.min(Math.max(y!, w.y + radius), w.y + w.height - radius)
    expect(Math.abs(Math.hypot(x! - cx, y! - cy) - radius)).toBeLessThan(0.01)
  }
}

describe('the purchase dialog’s avatar window', () => {
  beforeEach(() => {
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({ ...WINDOW, left: WINDOW.x, top: WINDOW.y, right: WINDOW.x + WINDOW.width, bottom: WINDOW.y + WINDOW.height, toJSON: () => null } as DOMRect)
  })
  afterEach(() => {
    vi.restoreAllMocks()
    document.body.innerHTML = ''
  })

  it('asks the app for the buyer wearing the one wearable, where the window is, and waits for it with a spinner', async () => {
    const l = link()
    const ui = createShopOverlay(vi.fn(), l)
    await act(async () => ui.show({ step: 'confirm', items: [hat], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    expect(opened(l)).toMatchObject({ urn: URN, emote: false, category: 'hat', rect: WINDOW, radius: 12, playing: true })
    expect(screen.getByRole('status', { name: 'Loading your avatar' })).toBeInTheDocument()
    // Not open before the avatar is drawn: the app's page, not the avatar, would show through.
    expect(dialogRoot().style.clipPath).toBe('')
    expect(hint()).toBeNull()
  })

  it('opens the dialog over the window once the app says the avatar is drawn, and closes it with the dialog', async () => {
    const l = link()
    const ui = createShopOverlay(vi.fn(), l)
    await act(async () => ui.show({ step: 'confirm', items: [hat], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    const id = opened(l)!.id
    const root = dialogRoot()
    l.answer({ type: 'bevy-app:shop-preview', v: 1, id: id + 1, state: 'ready' })
    expect(root.style.clipPath).toBe('')
    l.answer({ type: 'bevy-app:shop-preview', v: 1, id, state: 'ready' })
    // Open over the whole window: the hint is painted above the cut, not kept back in it.
    expectBareWindow(root.style.clipPath)
    expect(screen.queryByRole('status', { name: 'Loading your avatar' })).toBeNull()
    await act(async () => ui.hide())
    expect(l.posted.at(-1)).toMatchObject({ open: null })
    expect(root.style.clipPath).toBe('')
  })

  it('leaves the window closed and empty when the avatar can’t be drawn', async () => {
    const l = link()
    const ui = createShopOverlay(vi.fn(), l)
    await act(async () => ui.show({ step: 'insufficient', items: [hat], balance: 4, need: 9 }, { onClose: vi.fn(), onBuyCredits: vi.fn() }))
    l.answer({ type: 'bevy-app:shop-preview', v: 1, id: opened(l)!.id, state: 'failed' })
    expect(dialogRoot().style.clipPath).toBe('')
    expect(screen.queryByRole('status', { name: 'Loading your avatar' })).toBeNull()
    expect(hint()).toBeNull()
  })

  it('plays an emote, stops it with STOP and plays it again with PLAY, painted above the opening', async () => {
    const l = link()
    const ui = createShopOverlay(vi.fn(), l)
    await act(async () => ui.show({ step: 'confirm', items: [emote], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    expect(opened(l)).toMatchObject({ urn: URN, emote: true, category: null, playing: true })
    expect(screen.queryByRole('button', { name: 'Stop' })).toBeNull()
    l.answer({ type: 'bevy-app:shop-preview', v: 1, id: opened(l)!.id, state: 'ready' })
    // The button stays in the dialog, where Tab and a screen reader reach it, named for what a press does, with no
    // pressed state to read as "Stop, pressed"...
    const stop = screen.getByRole('button', { name: 'Stop' })
    expect(screen.getByRole('dialog')).toContainElement(stop)
    expect(stop).not.toHaveAttribute('aria-pressed')
    // ...and the window is open over all of it: the button and the hint are painted above the cut, hidden from a screen
    // reader, outside the dialog's cut layers, the hint over the button.
    expectBareWindow(dialogRoot().style.clipPath)
    const paint = stopPaint()
    expect(paint.closest('[aria-hidden="true"]')).not.toBeNull()
    expect(dialogRoot().contains(paint)).toBe(false)
    expect(dialogRoot().contains(hint())).toBe(false)
    expect(hint()).toHaveAttribute('data-over-play')
    // STOP's paint where it stands; the window around it is the mocked one
    vi.spyOn(paint, 'getBoundingClientRect').mockReturnValue({ x: 180, y: 600, left: 180, top: 600, right: 308, bottom: 632, width: 128, height: 32, toJSON: () => null } as DOMRect)
    const root = overlayRoot()
    // Over it, the pointer says it is a button; next to it, the avatar's.
    fireEvent.pointerMove(root, { pointerId: 1, clientX: 240, clientY: 616 })
    expect(root.style.cursor).toBe('pointer')
    expect(paint).toHaveAttribute('data-hover')
    fireEvent.pointerMove(root, { pointerId: 1, clientX: 240, clientY: 580 })
    expect(root.style.cursor).toBe('grab')
    expect(paint).not.toHaveAttribute('data-hover')
    // A press on it, taken by the overlay: the button's, not a drag of the avatar.
    expect(fireEvent.pointerDown(root, { pointerId: 2, button: 0, clientX: 200, clientY: 616 })).toBe(false)
    fireEvent.pointerMove(root, { pointerId: 2, clientX: 240, clientY: 616 })
    fireEvent.pointerUp(root, { pointerId: 2, clientX: 240, clientY: 616 })
    await act(async () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve())))
    expect(hands(l)).toEqual([])
    expect(opened(l)).toMatchObject({ playing: false })
    expect(screen.getByRole('button', { name: 'Play' })).not.toHaveAttribute('aria-pressed')
    expect(stopPaint('Play')).toBe(paint)
    // A press on it let go elsewhere does nothing, nor does a press next to it.
    fireEvent.pointerDown(root, { pointerId: 3, button: 0, clientX: 200, clientY: 616 })
    fireEvent.pointerUp(root, { pointerId: 3, clientX: 200, clientY: 560 })
    fireEvent.pointerDown(root, { pointerId: 4, button: 0, clientX: 200, clientY: 560 })
    // a drag of the avatar that crosses it stays a drag
    fireEvent.pointerMove(root, { pointerId: 4, clientX: 200, clientY: 616 })
    expect(root.style.cursor).toBe('grabbing')
    expect(paint).not.toHaveAttribute('data-hover')
    fireEvent.pointerUp(root, { pointerId: 4, clientX: 200, clientY: 616 })
    expect(opened(l)).toMatchObject({ playing: false })
    // A cancelled press on it does nothing either.
    fireEvent.pointerDown(root, { pointerId: 5, button: 0, clientX: 200, clientY: 616 })
    fireEvent.pointerCancel(root, { pointerId: 5, clientX: 200, clientY: 616 })
    expect(opened(l)).toMatchObject({ playing: false })
    // The button itself, as the keyboard presses it.
    fireEvent.click(screen.getByRole('button', { name: 'Play' }))
    expect(opened(l)).toMatchObject({ playing: true })
    expect(stopPaint()).toBe(paint)
  })

  // STOP goes when the avatar does: a passport taking the stage, which the app answers `failed`.
  describe.each([
    ['Buy Item', (ui: ReturnType<typeof createShopOverlay>) => ui.show({ step: 'confirm', items: [emote], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() })],
    [
      'its payment options',
      (ui: ReturnType<typeof createShopOverlay>) =>
        ui.show(
          { step: 'method', items: [emote], credits: { price: 13, balance: 82, pays: true }, mana: { price: 25n * 10n ** 18n, balance: 318n * 10n ** 18n, pays: true } },
          { onClose: vi.fn(), onPay: vi.fn() }
        )
    ],
    ['Insufficient Funds', (ui: ReturnType<typeof createShopOverlay>) => ui.show({ step: 'insufficient', items: [emote], balance: 4, need: 9 }, { onClose: vi.fn(), onBuyCredits: vi.fn() })]
  ])('when STOP goes in %s', (_, show) => {
    async function drawn(): Promise<{ l: ReturnType<typeof link>; answer: (state: 'ready' | 'failed') => void }> {
      const l = link()
      const ui = createShopOverlay(vi.fn(), l)
      await act(async () => show(ui))
      const answer = (state: 'ready' | 'failed') => l.answer({ type: 'bevy-app:shop-preview', v: 1, id: opened(l)!.id, state })
      answer('ready')
      return { l, answer }
    }
    const cancel = () => screen.getByRole('button', { name: 'Cancel' })

    it('gives the focus it held to CANCEL, the dialog’s first action, and none when STOP is back', async () => {
      const { answer } = await drawn()
      const stop = screen.getByRole('button', { name: 'Stop' })
      act(() => stop.focus())
      expect(stop).toHaveFocus()
      answer('failed')
      expect(screen.queryByRole('button', { name: 'Stop' })).toBeNull()
      expect(cancel()).toHaveFocus()
      expect(cancel().closest('[data-dialog-actions]')!.querySelector('button')).toBe(cancel())
      answer('ready')
      expect(screen.getByRole('button', { name: 'Stop' })).not.toHaveFocus()
      expect(cancel()).toHaveFocus()
      // that focus was handed over once: STOP going again, holding none, takes nothing from the page
      act(() => cancel().blur())
      answer('failed')
      expect(document.activeElement).toBe(document.body)
    })

    it('leaves the focus where it is when STOP goes without it', async () => {
      const { answer } = await drawn()
      const close = screen.getByRole('button', { name: 'Close' })
      act(() => close.focus())
      answer('failed')
      expect(close).toHaveFocus()
    })

    it('takes nothing back for a STOP blurred before it went', async () => {
      const { answer } = await drawn()
      const stop = screen.getByRole('button', { name: 'Stop' })
      act(() => stop.focus())
      act(() => stop.blur())
      answer('failed')
      expect(document.activeElement).toBe(document.body)
    })
  })

  it('stops waiting when the app never answers, and still opens for a late answer', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      const l = link()
      const ui = createShopOverlay(vi.fn(), l)
      await act(async () => ui.show({ step: 'confirm', items: [hat], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
      // past the app's own wait for the engine (15s): by then its answer, if it can give one, is on its way
      act(() => vi.advanceTimersByTime(15_000))
      expect(screen.getByRole('status', { name: 'Loading your avatar' })).toBeInTheDocument()
      act(() => vi.advanceTimersByTime(ANSWER_TIMEOUT_MS - 15_001))
      expect(screen.getByRole('status', { name: 'Loading your avatar' })).toBeInTheDocument()
      act(() => vi.advanceTimersByTime(1))
      expect(screen.queryByRole('status', { name: 'Loading your avatar' })).toBeNull()
      expect(dialogRoot().style.clipPath).toBe('')
      expect(hint()).toBeNull()
      l.answer({ type: 'bevy-app:shop-preview', v: 1, id: opened(l)!.id, state: 'ready' })
      expectBareWindow(dialogRoot().style.clipPath)
    } finally {
      vi.useRealTimers()
    }
  })

  it('keeps a drawn avatar open past that wait', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      const l = link()
      const ui = createShopOverlay(vi.fn(), l)
      await act(async () => ui.show({ step: 'confirm', items: [hat], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
      l.answer({ type: 'bevy-app:shop-preview', v: 1, id: opened(l)!.id, state: 'ready' })
      act(() => vi.advanceTimersByTime(2 * ANSWER_TIMEOUT_MS))
      expectBareWindow(dialogRoot().style.clipPath)
    } finally {
      vi.useRealTimers()
    }
  })

  it('asks again when the window moves: the dialog scrolls or the page is resized', async () => {
    const l = link()
    const ui = createShopOverlay(vi.fn(), l)
    await act(async () => ui.show({ step: 'confirm', items: [hat], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    const moved = { ...WINDOW, y: 150 }
    vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockReturnValue({ ...moved, left: moved.x, top: moved.y, right: moved.x + moved.width, bottom: moved.y + moved.height, toJSON: () => null } as DOMRect)
    await act(async () => void dialogRoot().querySelector('[role="dialog"]')!.dispatchEvent(new Event('scroll')))
    expect(opened(l)).toMatchObject({ rect: moved })
    const lower = { ...WINDOW, y: 260 }
    vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockReturnValue({ ...lower, left: lower.x, top: lower.y, right: lower.x + lower.width, bottom: lower.y + lower.height, toJSON: () => null } as DOMRect)
    await act(async () => void window.dispatchEvent(new Event('resize')))
    expect(opened(l)).toMatchObject({ rect: lower })
  })

  it('turns the drawn avatar with a drag in the window, and only there', async () => {
    const l = link()
    const ui = createShopOverlay(vi.fn(), l)
    await act(async () => ui.show({ step: 'confirm', items: [hat], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    const id = opened(l)!.id
    const root = overlayRoot()
    // not before the avatar is drawn
    fireEvent.pointerDown(root, { pointerId: 1, button: 0, clientX: 200, clientY: 400 })
    fireEvent.pointerMove(root, { pointerId: 1, clientX: 230, clientY: 400 })
    fireEvent.pointerUp(root, { pointerId: 1, clientX: 230, clientY: 400 })
    l.answer({ type: 'bevy-app:shop-preview', v: 1, id, state: 'ready' })
    expect(hands(l)).toEqual([])
    // outside the window, the press is the dialog's own
    fireEvent.pointerDown(root, { pointerId: 2, button: 0, clientX: 50, clientY: 400 })
    fireEvent.pointerMove(root, { pointerId: 2, clientX: 90, clientY: 400 })
    fireEvent.pointerUp(root, { pointerId: 2, clientX: 90, clientY: 400 })
    // in it
    expect(fireEvent.pointerDown(root, { pointerId: 3, button: 0, clientX: 200, clientY: 400 })).toBe(false)
    expect(root.style.cursor).toBe('grabbing')
    fireEvent.pointerMove(root, { pointerId: 3, clientX: 230, clientY: 410 })
    await waitFor(() => expect(hands(l)).toHaveLength(1))
    expect(hands(l)[0]).toMatchObject({ type: SHOP_PREVIEW_INPUT, v: 1, id, hand: { kind: 'drag', dx: 30 } })
    expect((hands(l)[0]!.hand as { seconds: number }).seconds).toBeGreaterThan(0)
    fireEvent.pointerUp(root, { pointerId: 3, clientX: 230, clientY: 410 })
    expect(root.style.cursor).toBe('grab')
    await act(async () => ui.hide())
    expect(root.style.cursor).toBe('')
  })

  it('says at the avatar’s feet what the window does until the buyer first turns it, and a press on the hint turns it', async () => {
    const l = link()
    const ui = createShopOverlay(vi.fn(), l)
    await act(async () => ui.show({ step: 'confirm', items: [hat], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    const id = opened(l)!.id
    l.answer({ type: 'bevy-app:shop-preview', v: 1, id, state: 'ready' })
    const shown = hint()!
    // painted above the cut, hidden from a screen reader
    expect(shown.closest('[aria-hidden="true"]')).not.toBeNull()
    expect(dialogRoot().contains(shown)).toBe(false)
    expect(shown).not.toHaveAttribute('data-over-play')
    expectBareWindow(dialogRoot().style.clipPath)
    // A press where it is lands on the overlay under it (it takes none): still the avatar's.
    fireEvent.pointerDown(overlayRoot(), { pointerId: 1, button: 0, clientX: 240, clientY: 630 })
    // a press alone says nothing yet
    expect(hint()).not.toBeNull()
    fireEvent.pointerMove(overlayRoot(), { pointerId: 1, clientX: 260, clientY: 630 })
    await waitFor(() => expect(hands(l)).toHaveLength(1))
    expect(hands(l)[0]).toMatchObject({ id, hand: { kind: 'drag', dx: 20 } })
    // turned once: the hint is gone, and the window still open
    expect(hint()).toBeNull()
    expectBareWindow(dialogRoot().style.clipPath)
    fireEvent.pointerUp(overlayRoot(), { pointerId: 1, clientX: 260, clientY: 630 })
  })

  it('takes the hint away at the first zoom too', async () => {
    const l = link()
    const ui = createShopOverlay(vi.fn(), l)
    await act(async () => ui.show({ step: 'confirm', items: [hat], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    l.answer({ type: 'bevy-app:shop-preview', v: 1, id: opened(l)!.id, state: 'ready' })
    // a wheel outside the window is not the avatar's
    fireEvent.wheel(overlayRoot(), { deltaY: -200, clientX: 50, clientY: 314 })
    expect(hint()).not.toBeNull()
    fireEvent.wheel(overlayRoot(), { deltaY: -200, clientX: 200, clientY: 314 })
    expect(hint()).toBeNull()
  })

  it('zooms the drawn avatar with the wheel toward the pointer, between the Shop’s bounds, and leaves the wheel alone elsewhere', async () => {
    const l = link()
    const ui = createShopOverlay(vi.fn(), l)
    await act(async () => ui.show({ step: 'confirm', items: [hat], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    const id = opened(l)!.id
    l.answer({ type: 'bevy-app:shop-preview', v: 1, id, state: 'ready' })
    const root = overlayRoot()
    expect(fireEvent.wheel(root, { deltaY: -200, clientX: 50, clientY: 314 })).toBe(true)
    expect(fireEvent.wheel(root, { deltaY: -200, clientX: 200, clientY: 314 })).toBe(false)
    await waitFor(() => expect(hands(l)).toHaveLength(1))
    expect(hands(l)[0]!.hand).toEqual({ kind: 'zoom', zoom: Math.exp(0.3), anchor: 0.25 })
    for (let i = 0; i < 20; i++) fireEvent.wheel(root, { deltaY: -400, clientX: 200, clientY: 314 })
    await waitFor(() => expect(hands(l).at(-1)!.hand).toMatchObject({ zoom: 2.5 }))
  })

  it('starts the wheel over from the whole body once the avatar is drawn anew, as a passport over the dialog leaves it', async () => {
    const l = link()
    const ui = createShopOverlay(vi.fn(), l)
    await act(async () => ui.show({ step: 'confirm', items: [hat], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    const id = opened(l)!.id
    l.answer({ type: 'bevy-app:shop-preview', v: 1, id, state: 'ready' })
    fireEvent.wheel(overlayRoot(), { deltaY: -200, clientX: 200, clientY: 314 })
    await waitFor(() => expect(hands(l)).toHaveLength(1))
    // a passport takes the stage, and gives it back once closed: the engine draws the whole body again
    l.answer({ type: 'bevy-app:shop-preview', v: 1, id, state: 'failed' })
    expect(dialogRoot().style.clipPath).toBe('')
    l.answer({ type: 'bevy-app:shop-preview', v: 1, id, state: 'ready' })
    fireEvent.wheel(overlayRoot(), { deltaY: -200, clientX: 200, clientY: 314 })
    await waitFor(() => expect(hands(l)).toHaveLength(2))
    expect(hands(l)[1]!.hand).toEqual({ kind: 'zoom', zoom: Math.exp(0.3), anchor: 0.25 })
  })

  it('keeps the wheel waiting for its frame through a move of the window, at the point it was asked at', async () => {
    const l = link()
    const ui = createShopOverlay(vi.fn(), l)
    await act(async () => ui.show({ step: 'confirm', items: [hat], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    l.answer({ type: 'bevy-app:shop-preview', v: 1, id: opened(l)!.id, state: 'ready' })
    // Frames run only when the test says.
    const waiting: FrameRequestCallback[] = []
    const frame = vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => waiting.push(callback))
    const nextFrame = (): void => act(() => waiting.splice(0).forEach((callback) => callback(0)))
    fireEvent.wheel(overlayRoot(), { deltaY: -200, clientX: 200, clientY: 314 })
    expect(hands(l)).toEqual([])
    const moved = { ...WINDOW, y: 150 }
    vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockReturnValue({ ...moved, left: moved.x, top: moved.y, right: moved.x + moved.width, bottom: moved.y + moved.height, toJSON: () => null } as DOMRect)
    await act(async () => void window.dispatchEvent(new Event('resize')))
    expect(opened(l)).toMatchObject({ rect: moved })
    expect(hands(l)).toEqual([])
    nextFrame()
    expect(hands(l).map((h) => h.hand)).toEqual([{ kind: 'zoom', zoom: Math.exp(0.3), anchor: 0.25 }])
    // the next turn of the wheel is read against where the window is now
    fireEvent.wheel(overlayRoot(), { deltaY: -200, clientX: 200, clientY: 264 })
    nextFrame()
    const second = hands(l).at(-1)?.hand as { kind: string; zoom: number; anchor: number }
    expect(second.kind).toBe('zoom')
    expect(second.zoom).toBeCloseTo(Math.exp(0.6), 10)
    // (264 - 150) / 456: against the window where it was first measured it would be (264 - 200) / 456
    expect(second.anchor).toBe(0.25)
    frame.mockRestore()
  })

  it('keeps turning the avatar through a move of the window mid-drag', async () => {
    const l = link()
    const ui = createShopOverlay(vi.fn(), l)
    await act(async () => ui.show({ step: 'confirm', items: [hat], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    const id = opened(l)!.id
    l.answer({ type: 'bevy-app:shop-preview', v: 1, id, state: 'ready' })
    const root = overlayRoot()
    fireEvent.pointerDown(root, { pointerId: 1, button: 0, clientX: 200, clientY: 400 })
    fireEvent.pointerMove(root, { pointerId: 1, clientX: 230, clientY: 400 })
    await waitFor(() => expect(hands(l)).toHaveLength(1))
    // the card re-centres (a notice appears) or the page is resized while the buyer holds the avatar
    const moved = { ...WINDOW, y: 150 }
    vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockReturnValue({ ...moved, left: moved.x, top: moved.y, right: moved.x + moved.width, bottom: moved.y + moved.height, toJSON: () => null } as DOMRect)
    await act(async () => void window.dispatchEvent(new Event('resize')))
    expect(opened(l)).toMatchObject({ rect: moved })
    expect(root.style.cursor).toBe('grabbing')
    fireEvent.pointerMove(root, { pointerId: 1, clientX: 250, clientY: 400 })
    await waitFor(() => expect(hands(l)).toHaveLength(2))
    expect(hands(l)[1]).toMatchObject({ id, hand: { kind: 'drag', dx: 20 } })
    fireEvent.pointerUp(root, { pointerId: 1, clientX: 250, clientY: 400 })
    expect(root.style.cursor).toBe('grab')
  })

  it('draws no avatar for a cart, a NAME, or where the page has no line to the app', async () => {
    const l = link()
    const ui = createShopOverlay(vi.fn(), l)
    await act(async () => ui.show({ step: 'confirm', items: [hat, emote], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    await act(async () => ui.show({ step: 'confirm', items: [{ kind: 'name' as const, name: 'Mojito', creator: '', rarity: '', credits: 94 }], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    expect(l.posted).toEqual([])
    await act(async () => ui.hide())
    const alone = createShopOverlay(vi.fn())
    await act(async () => alone.show({ step: 'confirm', items: [hat], balance: 700 }, { onClose: vi.fn(), onConfirm: vi.fn() }))
    expect(screen.getByRole('group', { name: "Santa's Hat" })).toBeVisible()
    expect(screen.queryByRole('status', { name: 'Loading your avatar' })).toBeNull()
  })
})
