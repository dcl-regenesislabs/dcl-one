import { afterEach, describe, it, expect, vi } from 'vitest'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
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
