import { afterEach, describe, it, expect, vi } from 'vitest'
import { render, screen, act, within, fireEvent } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { PhotoModeSnapshot } from '@explorer-core/engine/protocol'
import type { PhotoModeState } from '../../features/session/useEngineSession'
import { PhotoModeOverlay } from '../../features/photoMode/PhotoModeOverlay'
import { setBindingsSnapshot } from '../../lib/bindingLabels'

afterEach(() => setBindingsSnapshot([])) // module store leaks across tests

// DOMAIN: the photo-mode overlay — the buttons reach the engine through the session, and the
// capture effect follows the session's last capture.
describe('photo mode overlay', () => {
  const snapshot = (over: Partial<PhotoModeSnapshot> = {}): PhotoModeSnapshot => ({
    active: true,
    hudHidden: false,
    cursorLocked: true,
    phase: 'idle',
    storageCurrent: 1,
    storageMax: 500,
    storageLoaded: true,
    event: 'none',
    eventSeq: 0,
    previewJpegBase64: '',
    message: '',
    ...over
  })
  const photoMode = (over: Partial<PhotoModeState> = {}): PhotoModeState => ({
    snapshot: snapshot(),
    active: true,
    capture: null,
    set: vi.fn(),
    take: vi.fn(),
    ...over
  })

  it('Gallery closes photo mode before it opens the gallery, like the Gallery key', async () => {
    const calls: string[] = []
    const mode = photoMode({ set: vi.fn((enable: boolean) => calls.push(`set:${enable}`)) })
    render(<PhotoModeOverlay photoMode={mode} onOpenGallery={() => calls.push('gallery')} />)
    await userEvent.click(screen.getByRole('button', { name: 'Gallery' }))
    expect(calls).toEqual(['set:false', 'gallery'])
  })

  it('Close and Shoot reach the engine', async () => {
    const mode = photoMode()
    render(<PhotoModeOverlay photoMode={mode} onOpenGallery={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'Shoot' }))
    expect(mode.take).toHaveBeenCalledTimes(1)
    await userEvent.click(screen.getByRole('button', { name: 'Close camera' }))
    expect(mode.set).toHaveBeenCalledWith(false, 'button')
  })

  it.each([
    ['a photo is capturing', { phase: 'capturing' }],
    ['a photo is encoding', { phase: 'encoding' }],
    ['a photo is uploading', { phase: 'uploading' }],
    ['the storage is not known yet', { storageLoaded: false }]
  ] as [string, Partial<PhotoModeSnapshot>][])('Shoot refuses while %s, without looking disabled', async (_what, over) => {
    const mode = photoMode({ snapshot: snapshot(over) })
    render(<PhotoModeOverlay photoMode={mode} onOpenGallery={vi.fn()} />)
    const shoot = screen.getByRole('button', { name: 'Shoot' })
    expect(shoot).toHaveAttribute('aria-disabled', 'true')
    expect(shoot).not.toBeDisabled()
    await userEvent.click(shoot)
    expect(mode.take).not.toHaveBeenCalled()
  })

  it.each([
    ['ready', {}],
    ['busy', { phase: 'encoding' }]
  ] as [string, Partial<PhotoModeSnapshot>][])(
    'a pointer click on Shoot while %s leaves no focus on it, so Space and Enter reach the engine',
    async (_what, over) => {
      render(<PhotoModeOverlay photoMode={photoMode({ snapshot: snapshot(over) })} onOpenGallery={vi.fn()} />)
      const shoot = screen.getByRole('button', { name: 'Shoot' })
      await userEvent.click(shoot)
      expect(shoot).not.toHaveFocus()
      expect(document.body).toHaveFocus()
    }
  )

  it('a keyboard press on Shoot (a click with no count) keeps the focus on it', () => {
    const mode = photoMode()
    render(<PhotoModeOverlay photoMode={mode} onOpenGallery={vi.fn()} />)
    const shoot = screen.getByRole('button', { name: 'Shoot' })
    shoot.focus()
    fireEvent.click(shoot, { detail: 0 })
    expect(shoot).toHaveFocus()
    expect(mode.take).toHaveBeenCalledTimes(1)
  })

  it.each([
    ['the default Space binding', [], '[Space bar]'],
    ['Space bound', [[{ System: 'TakePhoto' }, ['Space']]], '[Space bar]'],
    ['a rebind', [[{ System: 'TakePhoto' }, ['KeyP']]], '[P]']
  ] as [string, Parameters<typeof setBindingsSnapshot>[0], string][])("Shoot's key hint follows %s", (_what, bindings, hint) => {
    act(() => setBindingsSnapshot(bindings))
    render(<PhotoModeOverlay photoMode={photoMode()} onOpenGallery={vi.fn()} />)
    expect(within(screen.getByRole('button', { name: 'Shoot' })).getByText(hint)).toBeTruthy()
  })

  it('the camera controls follow the bindings, scene movement included', async () => {
    act(() =>
      setBindingsSnapshot([
        [{ Scene: 'IaForward' }, ['KeyI']],
        [{ Scene: 'IaModifier' }, ['KeyM']],
        [{ System: 'HideNames' }, ['KeyH']]
      ])
    )
    render(<PhotoModeOverlay photoMode={photoMode()} onOpenGallery={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: /camera controls/i }))
    const panel = within(screen.getByRole('dialog', { name: 'Camera controls' }))
    const keysOf = (text: string): (string | null)[] =>
      Array.from(panel.getByText(text).closest('li')?.querySelectorAll('span > span') ?? []).map((k) => k.textContent)
    expect(keysOf('Move Forward/Backward')).toEqual(['I', 'S'])
    expect(keysOf('Increase Move/Pan Speed')).toEqual(['M'])
    expect(keysOf('Show/Hide Name tags')).toEqual(['H'])
  })

  it('a full storage replaces Shoot with the notice', () => {
    render(
      <PhotoModeOverlay photoMode={photoMode({ snapshot: snapshot({ storageCurrent: 500, storageMax: 500 }) })} onOpenGallery={vi.fn()} />
    )
    expect(screen.queryByRole('button', { name: 'Shoot' })).toBeNull()
    expect(screen.getByRole('alert').textContent).toMatch(/storage limit/)
  })

  it('a capture from before the overlay mounted is not replayed', () => {
    render(<PhotoModeOverlay photoMode={photoMode({ capture: { seq: 3, preview: 'AAAA' } })} onOpenGallery={vi.fn()} />)
    expect(screen.queryByTestId('photo-flash')).toBeNull()
    expect(screen.getByRole('button', { name: 'Shoot' })).not.toHaveAttribute('aria-disabled')
  })

  it('a capture plays the flash once per seq and blocks Shoot while it plays', () => {
    vi.useFakeTimers()
    try {
      const { rerender } = render(<PhotoModeOverlay photoMode={photoMode()} onOpenGallery={vi.fn()} />)
      expect(screen.queryByTestId('photo-flash')).toBeNull()
      rerender(<PhotoModeOverlay photoMode={photoMode({ capture: { seq: 1, preview: 'AAAA' } })} onOpenGallery={vi.fn()} />)
      expect(screen.getByTestId('photo-flash')).toBeTruthy()
      expect(screen.getByRole('button', { name: 'Shoot' })).toHaveAttribute('aria-disabled', 'true')
      act(() => vi.advanceTimersByTime(1200))
      rerender(<PhotoModeOverlay photoMode={photoMode({ capture: { seq: 1, preview: 'AAAA' } })} onOpenGallery={vi.fn()} />)
      expect(screen.queryByTestId('photo-flash')).toBeNull()
      expect(screen.getByRole('button', { name: 'Shoot' })).not.toHaveAttribute('aria-disabled')
      rerender(<PhotoModeOverlay photoMode={photoMode({ capture: { seq: 2, preview: 'BBBB' } })} onOpenGallery={vi.fn()} />)
      expect(screen.getByTestId('photo-flash')).toBeTruthy()
    } finally {
      vi.useRealTimers()
    }
  })
})
