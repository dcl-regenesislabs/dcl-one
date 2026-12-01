import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'

const { host, exitApplication, returnToLobby } = vi.hoisted(() => ({
  host: { native: false },
  exitApplication: vi.fn(),
  returnToLobby: vi.fn()
}))
vi.mock('@hud-host', async (original) => ({ ...(await original<object>()), isNativeHud: () => host.native }))
vi.mock('../../features/gate/exitApplication', () => ({ exitApplication }))
vi.mock('../../features/gate/returnToLobby', () => ({ returnToLobby }))

const { PopupHost, closeTopPopup, resetPopups } = await import('../../design')
const { LoadingFailure } = await import('../../features/error/LoadingFailure')
const { LOADING_TIMEOUT_MS, loadingFailure, loadingScreenShown } = await import('@explorer-core/features/session/loadingFailure')

const idle = { connectionLost: false, probing: false, sessionEnded: false, firstConnectionFailed: false, rooms: [] }

beforeEach(() => {
  host.native = false
  exitApplication.mockReset()
  returnToLobby.mockReset()
})
afterEach(() => { act(resetPopups); vi.useRealTimers() })

// DOMAIN: the screens that end an entry, Session Ended and Connection Error.
describe('loading failure', () => {
  it('Session Ended comes first and only exits, and Escape does not close it', async () => {
    expect(loadingFailure({ sessionEnded: true, firstConnectionFailed: true, loadingTimedOut: true })).toBe('sessionEnded')
    render(<><PopupHost /><LoadingFailure advances={0} loading state={{ ...idle, sessionEnded: true, firstConnectionFailed: true }} /></>)
    expect(screen.getAllByRole('alertdialog')).toHaveLength(1)
    expect(screen.getByRole('alertdialog', { name: 'Session Ended' })).toBeVisible()
    expect(screen.getByText('Your Session was ended because your account logged from another location.')).toBeVisible()
    expect(screen.getAllByRole('button').map(button => button.textContent)).toEqual(['Exit Application'])
    act(closeTopPopup)
    expect(screen.getByRole('alertdialog', { name: 'Session Ended' })).toBeVisible()
    await userEvent.click(screen.getByRole('button', { name: 'Exit Application' }))
    expect(exitApplication).toHaveBeenCalledTimes(1)
    // leaving is the only way on: the world behind it stays covered until the page or engine goes
    expect(screen.getByRole('alertdialog', { name: 'Session Ended' })).toBeVisible()
  })

  it('a failed first connection shows Connection Error, and Continue goes back to the lobby on the web', async () => {
    const { rerender } = render(<><PopupHost /><LoadingFailure advances={0} loading state={{ ...idle, firstConnectionFailed: true }} /></>)
    expect(screen.getByRole('alertdialog', { name: 'Connection Error' })).toBeVisible()
    expect(screen.getByText('We were unable to connect to Decentraland. Please verify your connection and retry.')).toBeVisible()
    expect(screen.getAllByRole('button').map(button => button.textContent)).toEqual(['Exit Application', 'Continue'])
    await userEvent.click(screen.getByRole('button', { name: 'Continue' }))
    expect(returnToLobby).toHaveBeenCalledTimes(1)
    // a connection that comes late lets the player in: the engine clears the failure
    rerender(<><PopupHost /><LoadingFailure advances={0} loading={false} state={idle} /></>)
    expect(screen.queryByRole('alertdialog')).toBeNull()
  })

  it('on the desktop Connection Error only exits', () => {
    host.native = true
    render(<><PopupHost /><LoadingFailure advances={0} loading state={{ ...idle, firstConnectionFailed: true }} /></>)
    expect(screen.getAllByRole('button').map(button => button.textContent)).toEqual(['Exit Application'])
  })

  it('a loading that keeps moving forward never times out; one that stops for two minutes does', () => {
    vi.useFakeTimers()
    const { rerender } = render(<><PopupHost /><LoadingFailure advances={0} loading state={idle} /></>)
    // a slow loading: a step forward every 90 s, for five minutes
    for (let step = 1; step <= 3; step++) {
      act(() => { vi.advanceTimersByTime(90_000) })
      rerender(<><PopupHost /><LoadingFailure advances={step} loading state={idle} /></>)
    }
    expect(screen.queryByRole('alertdialog')).toBeNull()
    act(() => { vi.advanceTimersByTime(LOADING_TIMEOUT_MS) })
    expect(screen.getByRole('alertdialog', { name: 'Connection Error' })).toBeVisible()
    // Escape and the scrim leave it up: its buttons are the way on
    act(closeTopPopup)
    expect(screen.getByRole('alertdialog', { name: 'Connection Error' })).toBeVisible()
    // a step forward after the dialog closes it, and the loading goes on
    rerender(<><PopupHost /><LoadingFailure advances={4} loading state={idle} /></>)
    expect(screen.queryByRole('alertdialog')).toBeNull()
  })

  it('a loading screen up for two minutes shows Connection Error, and a finished loading closes it', () => {
    vi.useFakeTimers()
    const { rerender } = render(<><PopupHost /><LoadingFailure advances={0} loading state={idle} /></>)
    act(() => { vi.advanceTimersByTime(LOADING_TIMEOUT_MS - 1) })
    expect(screen.queryByRole('alertdialog')).toBeNull()
    act(() => { vi.advanceTimersByTime(1) })
    expect(screen.getByRole('alertdialog', { name: 'Connection Error' })).toBeVisible()
    rerender(<><PopupHost /><LoadingFailure advances={0} loading={false} state={idle} /></>)
    expect(screen.queryByRole('alertdialog')).toBeNull()
    // the next loading gets its own two minutes
    rerender(<><PopupHost /><LoadingFailure advances={0} loading state={idle} /></>)
    act(() => { vi.advanceTimersByTime(LOADING_TIMEOUT_MS - 1) })
    expect(screen.queryByRole('alertdialog')).toBeNull()
  })

  it('Session Ended stays once shown, though the engine stops reporting it', () => {
    const { rerender } = render(<><PopupHost /><LoadingFailure advances={0} loading={false} state={{ ...idle, sessionEnded: true }} /></>)
    expect(screen.getByRole('alertdialog', { name: 'Session Ended' })).toBeVisible()
    rerender(<><PopupHost /><LoadingFailure advances={0} loading={false} state={null} /></>)
    expect(screen.getByRole('alertdialog', { name: 'Session Ended' })).toBeVisible()
  })

  it('the timer counts while the loading screen shows, which the editor and Create can cover', () => {
    expect(loadingScreenShown({ phase: 'entering', editorMode: 'off', createOpen: false })).toBe(true)
    expect(loadingScreenShown({ phase: 'entering', editorMode: 'edit', createOpen: false })).toBe(false)
    expect(loadingScreenShown({ phase: 'entering', editorMode: 'off', createOpen: true })).toBe(false)
    expect(loadingScreenShown({ phase: 'world', editorMode: 'off', createOpen: false })).toBe(false)
  })

  it('nothing shows without a cause', () => {
    render(<><PopupHost /><LoadingFailure advances={0} loading={false} state={null} /></>)
    expect(screen.queryByRole('alertdialog')).toBeNull()
  })
})
