// The Credits balance in the shared HUD (features/credits/useCredits): read from the host while its surface shows,
// and shown by the navigation bar's Shop panel and the lobby's top bar.
import { act, render, renderHook, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { HostCredits } from '@explorer-core/hostContract'

const host = vi.hoisted(() => ({ credits: null as HostCredits | null }))
vi.mock('@hud-host', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  IN_WORLD_SHOP: true,
  get credits() {
    return host.credits
  }
}))
vi.mock('@explorer-core/features/lobby/lobbyApi', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  fetchLandingPlace: vi.fn(async () => null),
  fetchConnected: vi.fn(async () => null),
  fetchRecents: vi.fn(async () => []),
  fetchHighlighted: vi.fn(async () => []),
  fetchWhereabouts: vi.fn(async () => new Map()),
  fetchCrowd: vi.fn(async () => ({ x: 5, y: 6 })),
  whereTitle: vi.fn(async () => 'Lobby')
}))

import { checkoutSiteUrl } from '@hud-host'
import { useCredits } from '../features/credits/useCredits'
import { LobbyHome } from '../features/lobby/LobbyHome'
import { SessionProvider } from '../features/session/SessionContext'
import type { EngineSession } from '../features/session/useEngineSession'
import { Sidebar } from '../features/sidebar/Sidebar'
import { fakeSession, renderSettled } from './harness'

const settle = () => act(async () => {})
let changed: () => void
let balance: ReturnType<typeof vi.fn<() => Promise<number | null>>>
let canBuy: ReturnType<typeof vi.fn<() => Promise<boolean>>>
let buy: ReturnType<typeof vi.fn<(input?: 'pointer' | 'keyboard') => Promise<void>>>

beforeEach(() => {
  changed = () => undefined
  balance = vi.fn(async () => 1250)
  canBuy = vi.fn(async () => false)
  buy = vi.fn(async () => undefined)
  host.credits = {
    balance,
    canBuy,
    buy,
    onChange: (fn) => {
      changed = fn
      return () => {
        changed = () => undefined
      }
    }
  }
})
afterEach(() => {
  host.credits = null
  vi.restoreAllMocks()
})

const wrapper = (session: EngineSession) =>
  function Wrapper({ children }: { children: React.ReactNode }): React.JSX.Element {
    return <SessionProvider value={session}>{children}</SessionProvider>
  }

describe('the Credits balance', () => {
  it('is read only while its surface shows, and again when the host says it changed', async () => {
    const view = renderHook(({ shown }) => useCredits(shown), { initialProps: { shown: false } })
    await settle()
    expect(balance).not.toHaveBeenCalled()
    expect(view.result.current).toBeUndefined()
    view.rerender({ shown: true })
    await settle()
    expect(view.result.current).toBe(1250)
    balance.mockResolvedValue(900)
    act(() => changed())
    // the last answer stays while it is read again
    expect(view.result.current).toBe(1250)
    await settle()
    expect(view.result.current).toBe(900)
    expect(balance).toHaveBeenCalledTimes(2)
  })

  it('reads one at a time: changes while a read is on its way are read once more after it, never alongside', async () => {
    const answers: Array<(credits: number) => void> = []
    balance.mockImplementation(() => new Promise<number>((resolve) => answers.push(resolve)))
    const view = renderHook(() => useCredits(true))
    act(() => changed())
    act(() => changed())
    act(() => changed())
    expect(answers).toHaveLength(1)
    await act(async () => answers[0]!(1250))
    expect(view.result.current).toBe(1250)
    // the three changes come to one more read, whose answer is the one kept
    expect(answers).toHaveLength(2)
    await act(async () => answers[1]!(900))
    expect(view.result.current).toBe(900)
    await settle()
    expect(answers).toHaveLength(2)
  })

  it('keeps the amount shown when a later read answers none, or the host throws', async () => {
    const view = renderHook(() => useCredits(true))
    await settle()
    expect(view.result.current).toBe(1250)
    // the host's answer for a read that failed
    balance.mockResolvedValue(null)
    act(() => changed())
    await settle()
    expect(view.result.current).toBe(1250)
    balance.mockRejectedValue(new Error('a host that throws'))
    act(() => changed())
    await settle()
    expect(view.result.current).toBe(1250)
    // and the next good answer replaces it
    balance.mockResolvedValue(7)
    act(() => changed())
    await settle()
    expect(view.result.current).toBe(7)
  })

  it('shows nothing where the first read answers none (a guest, a read that failed), or where no host reads one', async () => {
    balance.mockResolvedValue(null)
    const guest = renderHook(() => useCredits(true))
    await settle()
    expect(guest.result.current).toBeUndefined()
    host.credits = null
    const desktop = renderHook(() => useCredits(true))
    await settle()
    expect(desktop.result.current).toBeUndefined()
  })

  it('stays through a change of phase alone, with no new read', async () => {
    const session = fakeSession()
    let current = { ...session, phase: 'lobby' as typeof session.phase }
    const view = renderHook(() => useCredits(true), { wrapper: ({ children }) => wrapper(current)({ children }) })
    await settle()
    current = { ...current, phase: 'world' as typeof session.phase }
    view.rerender()
    await settle()
    expect(view.result.current).toBe(1250)
    expect(balance).toHaveBeenCalledTimes(1)
  })

  it('goes with the account it was read for', async () => {
    const session = fakeSession()
    const one = { ...session, login: { ...session.login, account: '0x' + '1'.repeat(40) } }
    const other = { ...session, login: { ...session.login, account: '0x' + '2'.repeat(40) } }
    let current = one
    const view = renderHook(() => useCredits(true), { wrapper: ({ children }) => wrapper(current)({ children }) })
    await settle()
    expect(view.result.current).toBe(1250)
    let answer: (credits: number) => void = () => undefined
    balance.mockImplementation(() => new Promise<number>((resolve) => (answer = resolve)))
    current = other
    view.rerender()
    expect(view.result.current).toBeUndefined()
    await act(async () => answer(7))
    expect(view.result.current).toBe(7)
  })
})

describe('where the balance shows', () => {
  it("the navigation bar's Shop panel shows it once opened", async () => {
    await renderSettled(<Sidebar session={fakeSession()} />)
    expect(balance).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('button', { name: 'Shop' }))
    const panel = within(screen.getByRole('dialog', { name: 'Shop' }))
    expect(await panel.findByText('1250')).toBeInTheDocument()
    expect(panel.getByRole('img', { name: 'Credits' })).toBeInTheDocument()
  })

  it("the lobby's top bar shows it before Notifications, and opens the credits page", async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const session = fakeSession()
    render(
      <SessionProvider value={session}>
        <LobbyHome onPick={session.pickDestination} setEngineViewport={session.setEngineViewport} />
      </SessionProvider>
    )
    const bar = within(screen.getByRole('navigation', { name: 'Lobby' }))
    const pill = await bar.findByRole('button', { name: '1250 Credits. Buy Credits' })
    expect(pill).toHaveTextContent('1250')
    const labels = bar.getAllByRole('button').map((b) => b.getAttribute('aria-label') ?? b.textContent)
    expect(labels.indexOf('1250 Credits. Buy Credits')).toBe(labels.indexOf('Notifications') - 1)
    await userEvent.click(pill)
    const [url, target, features] = open.mock.calls[0]!
    expect(String(url).startsWith(`${checkoutSiteUrl('/shop/credits')}?utm_source=`)).toBe(true)
    expect([target, features]).toEqual(['_blank', 'noopener'])
  })

  it("BUY CREDITS and the lobby's Credits open the host's dialog where this session can buy there, and no page", async () => {
    canBuy.mockResolvedValue(true)
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const session = fakeSession()
    render(
      <SessionProvider value={session}>
        <LobbyHome onPick={session.pickDestination} setEngineViewport={session.setEngineViewport} />
        <Sidebar session={session} />
      </SessionProvider>
    )
    await settle()
    await userEvent.click(await within(screen.getByRole('navigation', { name: 'Lobby' })).findByRole('button', { name: '1250 Credits. Buy Credits' }))
    expect(buy).toHaveBeenLastCalledWith('pointer')
    await userEvent.click(within(screen.getByRole('navigation', { name: 'Main navigation' })).getByRole('button', { name: 'Shop' }))
    const buyButton = within(screen.getByRole('dialog', { name: 'Shop' })).getByRole('button', { name: 'BUY CREDITS' })
    buyButton.focus()
    await userEvent.keyboard('{Enter}')
    expect(buy).toHaveBeenLastCalledWith('keyboard')
    expect(buy).toHaveBeenCalledTimes(2)
    expect(open).not.toHaveBeenCalled()
    // the panel closes as BUY CREDITS is pressed
    expect(screen.queryByRole('dialog', { name: 'Shop' })).toBeNull()
  })

  it("the lobby's top bar has no Credits where there is none to show", async () => {
    balance.mockResolvedValue(null)
    const session = fakeSession()
    render(
      <SessionProvider value={session}>
        <LobbyHome onPick={session.pickDestination} setEngineViewport={session.setEngineViewport} />
      </SessionProvider>
    )
    await settle()
    expect(within(screen.getByRole('navigation', { name: 'Lobby' })).queryByRole('button', { name: /Credits/ })).toBeNull()
  })
})
