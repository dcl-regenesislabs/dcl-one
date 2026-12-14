import { afterEach, describe, it, expect, vi } from 'vitest'

let isNative = false
vi.mock('@hud-host', async (importOriginal) => ({ ...(await importOriginal<object>()), isNativeHud: () => isNative }))
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { pending } from '@explorer-core/lib/analytics'
import { setBackpackOpener } from '../../features/backpack/backpackOpener'
import { NotificationsPanel } from '../../features/notifications/NotificationsPanel'
import type { NotificationsState } from '../../features/session/useEngineSession'
import { fakeSession } from '../harness'

function panel(over: Partial<NotificationsState>): NotificationsState {
  return { ...fakeSession().notifications, open: true, markAllRead: vi.fn(), toggle: vi.fn(), ...over }
}

afterEach(() => setBackpackOpener(null))

describe('notifications panel clicks', () => {
  it('a reward that reached the account opens the Backpack on Wearables, by click or Enter; one still in progress opens nothing', async () => {
    const opener = vi.fn()
    setBackpackOpener(opener)
    const reward = (id: string, type: string) => ({ id, type, timestamp: '2026', read: false, metadata: { title: `Reward ${id}` } })
    render(<NotificationsPanel notifications={panel({ list: [reward('a', 'reward_assignment'), reward('b', 'reward_in_progress')] })} />)
    const row = screen.getByRole('button', { name: /Reward a/ })
    await userEvent.click(row)
    row.focus()
    await userEvent.keyboard('{Enter}')
    expect(opener.mock.calls).toEqual([['wearables'], ['wearables']])
    expect(screen.queryByRole('button', { name: /Reward b/ })).toBeNull()
  })

  it('a ban warning opens Support, a ban checks the ban again, and a lifted ban opens nothing', async () => {
    const ban = (type: string) => ({ id: type, type, timestamp: '2026', read: false, metadata: {} })
    const recheck = vi.fn(async () => undefined)
    const openExternalUrl = vi.fn(async (_url: string) => true)
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const from = pending().length
    const support = () => pending().slice(from).filter((event) => event.event === 'open_support')
    try {
      render(
        <NotificationsPanel
          notifications={panel({ list: [ban('ban_warning'), ban('banned'), ban('ban_lifted')] })}
          platformBan={{ recheck }}
          openExternalUrl={openExternalUrl}
        />
      )
      expect(support()).toHaveLength(0)
      await userEvent.click(screen.getByRole('button', { name: /Policy Violation Detected/ }))
      expect(open).toHaveBeenCalledOnce()
      expect(open.mock.calls[0][0]).toMatch(/\/help\/$/)
      expect(openExternalUrl).not.toHaveBeenCalled()
      expect(recheck).not.toHaveBeenCalled()
      expect(support()).toHaveLength(1)

      // the native HUD has no tabs: the engine opens the page
      isNative = true
      await userEvent.click(screen.getByRole('button', { name: /Policy Violation Detected/ }))
      expect(openExternalUrl).toHaveBeenCalledOnce()
      expect(openExternalUrl.mock.calls[0][0]).toMatch(/\/help\/$/)
      expect(open).toHaveBeenCalledOnce()
      expect(support()).toHaveLength(2)

      await userEvent.click(screen.getByRole('button', { name: /You Have Been Banned/ }))
      expect(recheck).toHaveBeenCalledOnce()
      expect(screen.queryByRole('button', { name: /Your Access Has Been Restored/ })).toBeNull()
      expect(support().map((event) => event.preAuth)).toEqual([undefined, undefined])
    } finally {
      open.mockRestore()
      isNative = false
    }
  })

  it('Mark all read fires markAllRead (only when unread)', async () => {
    const n = panel({ unread: 2, list: [{ id: 'a', type: 'x', timestamp: '2026', read: false, metadata: {} }] })
    render(<NotificationsPanel notifications={n} />)
    await userEvent.click(screen.getByRole('button', { name: /Mark all read/i }))
    expect(vi.mocked(n.markAllRead)).toHaveBeenCalledTimes(1)
  })

  it('hides Mark all read when nothing is unread', () => {
    render(<NotificationsPanel notifications={panel({ unread: 0 })} />)
    expect(screen.queryByRole('button', { name: /Mark all read/i })).toBeNull()
  })

  it('close button toggles the panel', async () => {
    const n = panel({})
    render(<NotificationsPanel notifications={n} />)
    await userEvent.click(screen.getByRole('button', { name: /Close notifications/i }))
    expect(vi.mocked(n.toggle)).toHaveBeenCalledTimes(1)
  })
})
