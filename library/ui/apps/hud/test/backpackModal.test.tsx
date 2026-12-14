import { afterEach, describe, expect, it } from 'vitest'
import { act, fireEvent, render, screen, cleanup } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { BackpackModal } from '../features/backpack/BackpackModal'
import { SessionProvider } from '../features/session/SessionContext'
import { fakeSession } from './harness'
import { subscribeHudScale } from '@explorer-core/lib/hudScale'

afterEach(cleanup)

const session = fakeSession()

/** The lobby behind (its Shop pill, Notifications) and, open or not, the Shop's modal: a roving tab list whose
 *  unselected tab is out of the Tab sequence, the selected one, a control, and the modal's own Close. */
function view(open: boolean, popup = false): React.JSX.Element {
  return (
    <SessionProvider value={session}>
      <button type="button">Shop pill</button>
      <button type="button">Notifications</button>
      {open && (
        <BackpackModal label="Shop" onClose={() => undefined}>
          <div role="tablist">
            <button type="button" role="tab" tabIndex={-1} aria-selected="false">
              All
            </button>
            <button type="button" role="tab" tabIndex={0} aria-selected="true">
              Wearables
            </button>
          </div>
          <button type="button">Cart</button>
        </BackpackModal>
      )}
      {popup && <button type="button">Confirm purchase</button>}
    </SessionProvider>
  )
}

const focused = (): string | null => (document.activeElement as HTMLElement | null)?.getAttribute('aria-label') ?? document.activeElement?.textContent ?? null

/** The window changed by `change`, its resize event, then the animation frame the wide frame reads it in. */
async function resized(change: () => void): Promise<void> {
  await act(async () => {
    change()
    window.dispatchEvent(new Event('resize'))
    await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()))
  })
}

// A menu page over the lobby (the Backpack, the Shop) takes the keyboard while it is open.
describe('the lobby modal', () => {
  it('is the Shop’s wider frame when asked for, and the Backpack’s otherwise', () => {
    const frame = (size?: 'wide') => (
      <SessionProvider value={session}>
        <BackpackModal label={size ? 'Shop' : 'Backpack'} size={size} onClose={() => undefined}>
          <span />
        </BackpackModal>
      </SessionProvider>
    )
    render(frame('wide'))
    expect(screen.getByRole('dialog', { name: 'Shop' }).className).toMatch(/wide/)
    cleanup()
    render(frame())
    expect(screen.getByRole('dialog', { name: 'Backpack' }).className).not.toMatch(/wide/)
  })

  it('shrinks the wide frame whole where the window can’t hold it at the HUD’s scale, following the window', async () => {
    const was = { width: window.innerWidth, height: window.innerHeight }
    const window_ = (width: number, height: number): void => {
      Object.defineProperty(window, 'innerWidth', { configurable: true, value: width })
      Object.defineProperty(window, 'innerHeight', { configurable: true, value: height })
    }
    try {
      // No HUD scale installed here: 1, so a window under 1740×1000 shrinks the frame by the smaller ratio.
      window_(870, 2000)
      render(
        <SessionProvider value={session}>
          <BackpackModal label="Shop" size="wide" onClose={() => undefined}>
            <span />
          </BackpackModal>
        </SessionProvider>
      )
      const frame = screen.getByRole('dialog', { name: 'Shop' })
      expect(frame.style.getPropertyValue('--frame-scale')).toBe('0.5')
      // The height alone bounds it: 500 of the frame's 1000.
      await resized(() => window_(1740, 500))
      expect(frame.style.getPropertyValue('--frame-scale')).toBe('0.5')
      await resized(() => window_(435, 2000))
      expect(frame.style.getPropertyValue('--frame-scale')).toBe('0.25')
      // Room for it at the HUD's scale: the HUD's own, no frame scale.
      await resized(() => window_(4000, 4000))
      expect(frame.style.getPropertyValue('--frame-scale')).toBe('')
    } finally {
      window_(was.width, was.height)
    }
  })

  it('leaves no scale of its own on a frame that stops being wide', () => {
    const was = { width: window.innerWidth, height: window.innerHeight }
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: 435 })
    try {
      const modal = (size: 'wide' | 'page') => (
        <SessionProvider value={session}>
          <BackpackModal label="Shop" size={size} onClose={() => undefined}>
            <span />
          </BackpackModal>
        </SessionProvider>
      )
      const { rerender } = render(modal('wide'))
      const frame = screen.getByRole('dialog', { name: 'Shop' })
      expect(frame.style.getPropertyValue('--frame-scale')).toBe('0.25')
      rerender(modal('page'))
      expect(frame.style.getPropertyValue('--frame-scale')).toBe('')
      rerender(modal('wide'))
      expect(frame.style.getPropertyValue('--frame-scale')).toBe('0.25')
    } finally {
      Object.defineProperty(window, 'innerWidth', { configurable: true, value: was.width })
    }
  })

  it('wakes what measures the scaled layout once the frame’s own scale is in place, and when the frame only moves', async () => {
    const was = { width: window.innerWidth, height: window.innerHeight }
    const window_ = (width: number, height: number): void => {
      Object.defineProperty(window, 'innerWidth', { configurable: true, value: width })
      Object.defineProperty(window, 'innerHeight', { configurable: true, value: height })
      window.dispatchEvent(new Event('resize'))
    }
    // Each wake records the frame's scale as a measurer would find it then.
    const seen: string[] = []
    const stop = subscribeHudScale(() => seen.push(screen.queryByRole('dialog', { name: 'Shop' })?.style.getPropertyValue('--frame-scale') ?? 'none'))
    try {
      Object.defineProperty(window, 'innerWidth', { configurable: true, value: 870 })
      Object.defineProperty(window, 'innerHeight', { configurable: true, value: 2000 })
      render(
        <SessionProvider value={session}>
          <BackpackModal label="Shop" size="wide" onClose={() => undefined}>
            <span />
          </BackpackModal>
        </SessionProvider>
      )
      expect(seen.at(-1)).toBe('0.5')
      // Across to a smaller scale: woken with the new one in place.
      await resized(() => window_(435, 2000))
      expect(seen.at(-1)).toBe('0.25')
      // The same scale, the frame moved (a shorter window): woken again.
      const before = seen.length
      await resized(() => window_(435, 1500))
      expect(seen.length).toBeGreaterThan(before)
      expect(seen.at(-1)).toBe('0.25')
    } finally {
      stop()
      window_(was.width, was.height)
    }
  })

  it('moves focus into itself and gives it back to the opener on close', () => {
    const { rerender } = render(view(false))
    const opener = screen.getByRole('button', { name: 'Shop pill' })
    opener.focus()
    rerender(view(true))
    expect(screen.getByRole('dialog', { name: 'Shop' })).toHaveFocus()
    rerender(view(false))
    expect(opener).toHaveFocus()
  })

  it('cycles Tab and Shift+Tab over the tab stops only, from where it starts too, never reaching the lobby', async () => {
    render(view(true))
    // Shift+Tab from the dialog itself: the last stop, its Close
    await userEvent.tab({ shift: true })
    expect(focused()).toBe('Close')
    // Tab from Close: the first stop, the selected tab, never the unselected one
    await userEvent.tab()
    expect(focused()).toBe('Wearables')
    // Shift+Tab from the first stop: back to Close
    await userEvent.tab({ shift: true })
    expect(focused()).toBe('Close')
  })

  it('leaves the keyboard to an upper dialog that holds the focus', () => {
    render(view(true, true))
    const confirm = screen.getByRole('button', { name: 'Confirm purchase' })
    confirm.focus()
    // the modal's trap neither takes the key nor moves the focus: the upper dialog's own trap handles it
    expect(fireEvent.keyDown(confirm, { key: 'Tab', shiftKey: true })).toBe(true)
    expect(fireEvent.keyDown(confirm, { key: 'Tab' })).toBe(true)
    expect(confirm).toHaveFocus()
  })
})
