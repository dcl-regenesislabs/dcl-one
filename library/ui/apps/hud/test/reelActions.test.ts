import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, render, renderHook, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { createElement, type ReactElement } from 'react'
import { expectConsoleOutput } from '@explorer-core/test/console'

const { native, showToast } = vi.hoisted(() => ({ native: { value: false }, showToast: vi.fn() }))
vi.mock('@hud-host', async (original) => ({ ...(await original<object>()), isNativeHud: () => native.value }))
vi.mock('../design', async (original) => ({ ...(await original<object>()), showToast }))

const { GALLERY_TOAST_PLACE, REEL_MESSAGES, confirmReelDelete, copyReelLink, downloadReel, placeReelToasts, reelToastPlace, reelZipName, shareReelToX, shareToXUrl, viewerToastPlace, withImageExtension } =
  await import('../features/gallery/reelActions')
const { PopupHost, openPopup, resetPopups, topPopupOrder } = await import('../design')
const { useOwnReelActions } = await import('../features/gallery/useOwnReelActions')

type Listener = (payload: unknown) => void
// The page subscribes once for its lifetime, so the listeners outlive each test.
const listeners = new Map<string, Listener>()
const hadCef = 'cef' in window

beforeEach(() => {
  native.value = false
  showToast.mockReset()
  Object.assign(navigator, { clipboard: { writeText: vi.fn(async () => undefined) } })
  vi.stubGlobal('fetch', vi.fn(async () => new Response(new Blob(['jpeg']), { status: 200 })))
  URL.createObjectURL = vi.fn(() => 'blob:cef://localhost/1')
  URL.revokeObjectURL = vi.fn()
  // jsdom cannot follow the download link
  vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {})
})

afterEach(() => {
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
  vi.useRealTimers()
  if (!hadCef) delete (window as { cef?: unknown }).cef
})

const toasts = (): string[] => showToast.mock.calls.map((c) => c[0] as string)

describe("where the camera reel's notices show", () => {
  const placeOf = (call: number): unknown => (showToast.mock.calls[call][1] as { at?: unknown }).at

  it('is the stack at the top of the screen until a surface places them', async () => {
    copyReelLink('p1')
    await vi.waitFor(() => expect(toasts()).toEqual([REEL_MESSAGES.linkCopied]))
    expect(placeOf(0)).toBeUndefined()
  })

  it("is the Gallery's header band while the Gallery is the surface, and the photo once it is opened over it", async () => {
    const leaveGallery = placeReelToasts(GALLERY_TOAST_PLACE)
    copyReelLink('p1')
    await vi.waitFor(() => expect(showToast).toHaveBeenCalledTimes(1))
    expect(placeOf(0)).toEqual({ y: 104 })
    const leaveViewer = placeReelToasts(viewerToastPlace(true))
    copyReelLink('p1')
    await vi.waitFor(() => expect(showToast).toHaveBeenCalledTimes(2))
    expect(placeOf(1)).toEqual({ y: 44, dx: -240 })
    leaveViewer()
    expect(reelToastPlace()).toEqual({ y: 104 })
    leaveGallery()
    expect(reelToastPlace()).toBeUndefined()
  })

  it('leaving a surface under the opened photo keeps the photo as the place', () => {
    const leaveGallery = placeReelToasts(GALLERY_TOAST_PLACE)
    const leaveViewer = placeReelToasts(viewerToastPlace(false))
    leaveGallery()
    expect(reelToastPlace()).toEqual({ y: 44, dx: 0 })
    leaveViewer()
    expect(reelToastPlace()).toBeUndefined()
  })
})

describe("where the camera reel's notices show under other popups", () => {
  afterEach(() => resetPopups())

  it('is the stack at the top while a popup that places none is over the Gallery, and the band again once it closes', () => {
    const leaveGallery = placeReelToasts(GALLERY_TOAST_PLACE)
    const closePassport = openPopup(() => null)
    expect(reelToastPlace()).toBeUndefined()
    closePassport()
    expect(reelToastPlace()).toEqual({ y: 104 })
    leaveGallery()
  })

  it('is the opened photo only while the photo is the popup on top', () => {
    const leaveGallery = placeReelToasts(GALLERY_TOAST_PLACE)
    const closeViewer = openPopup(() => null)
    const leaveViewer = placeReelToasts(viewerToastPlace(true), topPopupOrder())
    expect(reelToastPlace()).toEqual({ y: 44, dx: -240 })
    // A passport opened from the photo: its Photos tab names no place, and neither surface under it lends its own.
    const closePassport = openPopup(() => null)
    expect(reelToastPlace()).toBeUndefined()
    // An opened photo of that passport is a surface of its own.
    const closeSecondViewer = openPopup(() => null)
    const leaveSecondViewer = placeReelToasts(viewerToastPlace(false), topPopupOrder())
    expect(reelToastPlace()).toEqual({ y: 44, dx: 0 })
    leaveSecondViewer()
    closeSecondViewer()
    expect(reelToastPlace()).toBeUndefined()
    closePassport()
    expect(reelToastPlace()).toEqual({ y: 44, dx: -240 })
    leaveViewer()
    closeViewer()
    expect(reelToastPlace()).toEqual({ y: 104 })
    leaveGallery()
    expect(reelToastPlace()).toBeUndefined()
  })
})

describe('shareReelToX', () => {
  it('opens a tab on web', () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const external = vi.fn(async () => true)
    shareReelToX('r1', external)
    expect(open).toHaveBeenCalledWith(shareToXUrl('r1'), '_blank', 'noopener')
    expect(external).not.toHaveBeenCalled()
    open.mockRestore()
  })

  it('hands the post to the engine on native, where the HUD has no tabs', () => {
    native.value = true
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const external = vi.fn(async () => true)
    shareReelToX('r1', external)
    expect(external).toHaveBeenCalledWith(shareToXUrl('r1'))
    expect(open).not.toHaveBeenCalled()
    expect(navigator.clipboard.writeText).toHaveBeenCalledWith(shareToXUrl('r1'))
    open.mockRestore()
  })
})

describe('downloadReel', () => {
  it('toasts once the browser has the file on web', async () => {
    await downloadReel('https://img/feb.jpg')
    expect(toasts()).toEqual([REEL_MESSAGES.downloaded])
  })

  describe('on native', () => {
    const emit = vi.fn()
    beforeEach(() => {
      emit.mockReset()
      ;(window as { cef?: unknown }).cef = { emit, listen: (id: string, cb: Listener) => listeners.set(id, cb) }
    })

    it('waits for the engine to report the file saved', async () => {
      const done = downloadReel('https://img/feb.jpg')
      await vi.waitFor(() => expect(URL.createObjectURL).toHaveBeenCalled())
      expect(toasts()).toEqual([])
      listeners.get('download')?.(JSON.stringify({ url: 'blob:cef://localhost/1', ok: true }))
      await done
      expect(toasts()).toEqual([REEL_MESSAGES.downloaded])
      expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:cef://localhost/1')
    })

    it('the toast names the folder, which a click opens once', async () => {
      const done = downloadReel('https://img/feb.jpg')
      await vi.waitFor(() => expect(URL.createObjectURL).toHaveBeenCalled())
      listeners.get('download')?.(JSON.stringify({ url: 'blob:cef://localhost/1', ok: true, dir: '/home/ada/Downloads' }))
      await done
      expect(showToast.mock.calls[0][1]).toMatchObject({ duration: 3000 })
      render(showToast.mock.calls[0][0] as ReactElement)
      expect(screen.getByText(REEL_MESSAGES.downloaded)).toBeInTheDocument()
      const folder = screen.getByRole('button', { name: 'Open /home/ada/Downloads' })
      expect(folder).toHaveTextContent('/home/ada/Downloads')
      await userEvent.click(folder)
      await userEvent.click(folder)
      expect(emit.mock.calls).toEqual([[{ to: 'engine', kind: 'openDownloads' }]])
    })

    it('reports a save the engine refused or could not finish', async () => {
      expectConsoleOutput('warn', [['[gallery] download failed', new Error('the engine did not save the file')]])
      const done = downloadReel('https://img/feb.jpg')
      await vi.waitFor(() => expect(URL.createObjectURL).toHaveBeenCalled())
      listeners.get('download')?.(JSON.stringify({ url: 'blob:cef://localhost/1', ok: false }))
      await done
      expect(toasts()).toEqual([REEL_MESSAGES.failure])
    })

    it('ignores the report of another download, and fails when none comes', async () => {
      vi.useFakeTimers()
      expectConsoleOutput('warn', [['[gallery] download failed', new Error('the engine did not save the file')]])
      const done = downloadReel('https://img/feb.jpg')
      await vi.advanceTimersByTimeAsync(0)
      listeners.get('download')?.(JSON.stringify({ url: 'blob:cef://localhost/other', ok: true }))
      await vi.advanceTimersByTimeAsync(30_000)
      await done
      expect(toasts()).toEqual([REEL_MESSAGES.failure])
    })
  })
})

describe('withImageExtension', () => {
  it.each([
    ['800', 'image/jpeg', '800.jpg'],
    ['800', '', '800.jpg'],
    ['800', 'image/png', '800.png'],
    ['800', 'image/webp; charset=binary', '800.webp'],
    ['800', 'text/html', '800.jpg'],
    ['abc-123.jpg', 'image/jpeg', 'abc-123.jpg'],
    ['pic.PNG', 'image/jpeg', 'pic.PNG'],
    ['photo', 'image/jpeg', 'photo.jpg']
  ])('names %s (%s) %s', (name, type, expected) => {
    expect(withImageExtension(name, type)).toBe(expected)
  })
})

describe('reelZipName', () => {
  it('names the zip for the local date', () => {
    expect(reelZipName(new Date(2026, 11, 3, 23, 59))).toBe('decentraland-photos-2026-12-03.zip')
    expect(reelZipName(new Date(2027, 0, 9, 0, 1))).toBe('decentraland-photos-2027-01-09.zip')
  })
})

describe('confirmReelDelete', () => {
  it('asks about the one photo, or about N photos for a batch', async () => {
    render(createElement(PopupHost))
    for (const [count, title] of [
      [undefined, 'Are you sure you want to permanently delete this photo?'],
      [1, 'Are you sure you want to permanently delete this photo?'],
      [5, 'Are you sure you want to permanently delete 5 photos?']
    ] as const) {
      let answer!: ReturnType<typeof confirmReelDelete>
      act(() => {
        answer = confirmReelDelete(count)
      })
      expect(await screen.findByText(title)).toBeInTheDocument()
      await userEvent.click(screen.getByRole('button', { name: 'DELETE' }))
      expect(await answer).toBe(true)
    }
  })

  it('resolves false when the player cancels', async () => {
    render(createElement(PopupHost))
    let answer!: ReturnType<typeof confirmReelDelete>
    act(() => {
      answer = confirmReelDelete(3)
    })
    await userEvent.click(await screen.findByRole('button', { name: 'CANCEL' }))
    expect(await answer).toBe(false)
  })
})

describe('visibility writes', () => {
  const photo = (id: string): { id: string; url: string; dateTime: string } => ({ id, url: `https://img/${id}.jpg`, dateTime: '1709856000' })
  function setup(): { asked: Array<{ id: string; isPublic: boolean; settle: (ok: boolean) => void }>; mark: ReturnType<typeof vi.fn>; setPublic: ReturnType<typeof useOwnReelActions>['setPublic'] } {
    const asked: Array<{ id: string; isPublic: boolean; settle: (ok: boolean) => void }> = []
    const write = (id: string, isPublic: boolean): Promise<{ ok: boolean }> => new Promise((r) => asked.push({ id, isPublic, settle: (ok) => r({ ok }) }))
    const mark = vi.fn()
    const list = { remove: vi.fn(() => -1), restore: vi.fn(), setPublic: mark, setStorage: vi.fn() }
    const { result } = renderHook(() => useOwnReelActions({ setPublic: write, remove: vi.fn(async () => ({ ok: true })) }, list))
    return { asked, mark, setPublic: result.current.setPublic }
  }

  it("asks for a photo's writes one at a time, in the order they were made", async () => {
    const { asked, mark, setPublic } = setup()
    const first = setPublic(photo('a'), true)
    const second = setPublic(photo('a'), false)
    await act(async () => {})
    expect(asked.map((w) => w.isPublic)).toEqual([true])
    asked[0].settle(false)
    expect(await first).toBe(false)
    await act(async () => {})
    expect(asked.map((w) => w.isPublic)).toEqual([true, false])
    asked[1].settle(true)
    expect(await second).toBe(true)
    expect(mark.mock.calls).toEqual([['a', false]])
    expect(toasts()).toEqual([REEL_MESSAGES.failure, REEL_MESSAGES.updated])
  })

  it('does not hold one photo for another', async () => {
    const { asked, setPublic } = setup()
    void setPublic(photo('a'), true)
    void setPublic(photo('b'), true)
    await act(async () => {})
    expect(asked.map((w) => w.id)).toEqual(['a', 'b'])
    asked.forEach((w) => w.settle(true))
  })
})
