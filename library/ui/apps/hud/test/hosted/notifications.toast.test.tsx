import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { act, render, screen } from '@testing-library/react'
import type { AppNotification } from '@explorer-core/engine/protocol'
import { pending } from '@explorer-core/lib/analytics'
import {
  NotificationToastHost,
  TOAST_MS,
  clearNotificationToasts,
  queueNotificationToasts
} from '../../features/notifications/NotificationToast'
import { ago } from '../../features/notifications/summary'
import { setBackpackOpener } from '../../features/backpack/backpackOpener'
import { NOTIFICATIONS_KEPT, type NotificationsState } from '../../features/session/useEngineSession'
import { SessionProvider } from '../../features/session/SessionContext'
import { fakeSession, renderSession, enterAsGuest, soundsPlayed } from '../harness'

const notif = (id: string, over: Partial<AppNotification> = {}): AppNotification => ({
  id,
  type: 'item_sold',
  timestamp: String(Date.now()),
  read: false,
  metadata: { title: `Title ${id}` },
  ...over
})

function host(over: Partial<NotificationsState> = {}): NotificationsState {
  const n = { ...fakeSession().notifications, toggle: vi.fn(), ...over }
  render(<NotificationToastHost notifications={n} />)
  return n
}

beforeEach(() => {
  vi.useFakeTimers()
})
afterEach(() => {
  act(() => clearNotificationToasts())
  setBackpackOpener(null)
  vi.useRealTimers()
})

describe('new-notification toasts', () => {
  it('a toast with a sound plays it once as it shows, each in its turn; the others are silent', () => {
    const session = fakeSession()
    const played = (): string[] => soundsPlayed(session)
    const view = render(
      <SessionProvider value={session}>
        <NotificationToastHost notifications={session.notifications} />
      </SessionProvider>
    )
    act(() =>
      queueNotificationToasts([
        notif('request', { type: 'social_service_friendship_request' }),
        notif('accepted', { type: 'social_service_friendship_accepted' }),
        notif('badge', { type: 'badge_granted' }),
        notif('goal', { type: 'credits_goal_completed' }),
        notif('sold'),
        notif('odd', { type: 'toString' })
      ])
    )
    expect(played()).toEqual(['toastFriendRequest'])
    // another render of the same toast is not the toast showing again
    view.rerender(
      <SessionProvider value={{ ...session }}>
        <NotificationToastHost notifications={session.notifications} />
      </SessionProvider>
    )
    expect(played()).toEqual([])
    for (const next of [['toastFriendAccepted'], ['toastReward'], ['toastReward'], [], []]) {
      act(() => vi.advanceTimersByTime(TOAST_MS))
      expect(played()).toEqual(next)
    }
  })

  it('shows one toast at a time, in the order queued, each for TOAST_MS', () => {
    host()
    act(() => queueNotificationToasts([notif('a'), notif('b')]))
    expect(screen.getByText('Title a')).toBeTruthy()
    expect(screen.queryByText('Title b')).toBeNull()
    act(() => vi.advanceTimersByTime(TOAST_MS))
    expect(screen.queryByText('Title a')).toBeNull()
    expect(screen.getByText('Title b')).toBeTruthy()
    act(() => vi.advanceTimersByTime(TOAST_MS))
    expect(screen.queryByText('Title b')).toBeNull()
  })

  it('clicking a toast opens the notifications panel and shows the next one', () => {
    const n = host()
    act(() => queueNotificationToasts([notif('a'), notif('b')]))
    act(() => screen.getByRole('button', { name: /Title a/ }).click())
    expect(vi.mocked(n.toggle)).toHaveBeenCalledTimes(1)
    expect(screen.getByText('Title b')).toBeTruthy()
  })

  it('opens Support from a warning toast and counts only that action', () => {
    const recheck = vi.fn(async () => undefined)
    const n = { ...fakeSession().notifications, toggle: vi.fn() }
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const from = pending().length
    const support = () => pending().slice(from).filter((event) => event.event === 'open_support')
    try {
      render(<NotificationToastHost notifications={n} platformBan={{ recheck }} />)
      act(() => queueNotificationToasts([
        notif('w', { type: 'ban_warning', metadata: {} }),
        notif('b', { type: 'banned', metadata: {} }),
        notif('l', { type: 'ban_lifted', metadata: {} })
      ]))
      expect(support()).toHaveLength(0)
      act(() => screen.getByRole('button', { name: /Policy Violation Detected/ }).click())
      expect(open).toHaveBeenCalledOnce()
      expect(open.mock.calls[0][0]).toMatch(/\/help\/$/)
      expect(support()).toHaveLength(1)

      act(() => screen.getByRole('button', { name: /You Have Been Banned/ }).click())
      expect(recheck).toHaveBeenCalledOnce()
      expect(n.toggle).not.toHaveBeenCalled()
      expect(support()).toHaveLength(1)

      act(() => screen.getByRole('button', { name: /Your Access Has Been Restored/ }).click())
      expect(n.toggle).toHaveBeenCalledOnce()
      expect(support().map((event) => event.preAuth)).toEqual([undefined])
    } finally {
      open.mockRestore()
    }
  })

  it('clicking a reward that reached the account opens the Backpack on Wearables, not the panel', () => {
    const opener = vi.fn()
    setBackpackOpener(opener)
    const n = host()
    act(() => queueNotificationToasts([notif('r', { type: 'reward_assignment' }), notif('b')]))
    act(() => screen.getByRole('button', { name: /Title r/ }).click())
    expect(opener).toHaveBeenCalledExactlyOnceWith('wearables')
    expect(vi.mocked(n.toggle)).not.toHaveBeenCalled()
    expect(screen.getByText('Title b')).toBeTruthy()
  })

  it('does not toggle the panel closed when it is already open', () => {
    const n = host({ open: true })
    act(() => queueNotificationToasts([notif('a')]))
    act(() => screen.getByRole('button', { name: /Title a/ }).click())
    expect(vi.mocked(n.toggle)).not.toHaveBeenCalled()
  })

  it('clear drops the toast on screen and the queue', () => {
    host()
    act(() => queueNotificationToasts([notif('a'), notif('b')]))
    act(() => clearNotificationToasts())
    act(() => vi.advanceTimersByTime(TOAST_MS * 2))
    expect(screen.queryByRole('button')).toBeNull()
  })
})

describe('notification age', () => {
  it('reads the service timestamp, a string of epoch ms', () => {
    expect(ago(String(Date.now() - 5 * 60_000))).toBe('5m')
    expect(ago(new Date(Date.now() - 2 * 3_600_000).toISOString())).toBe('2h')
    expect(ago('not a date')).toBe('')
  })
})

describe('notificationsNew in the session', () => {
  it('prepends only unknown ids and toasts them oldest first', async () => {
    vi.useRealTimers()
    const h = renderSession()
    await enterAsGuest(h)
    h.driver.emit({ kind: 'notifications', notifications: [notif('a')] })
    vi.useFakeTimers()
    render(<NotificationToastHost notifications={h.session().notifications} />)
    const at = (minutesAgo: number): Partial<AppNotification> => ({ timestamp: String(Date.now() - minutesAgo * 60_000) })
    // Shuffled on purpose: the session sorts them, newest first in the list, oldest first as toasts.
    act(() =>
      h.driver.emit({
        kind: 'notificationsNew',
        notifications: [notif('d', at(3)), notif('b', at(1)), notif('a', at(0)), notif('e', at(4)), notif('c', at(2))]
      })
    )
    // 'a' was already in the list, so it is neither added again nor toasted.
    expect(h.session().notifications.list.map((n) => n.id)).toEqual(['b', 'c', 'd', 'e', 'a'])
    expect(h.session().notifications.unread).toBe(5)
    for (const id of ['e', 'd', 'c', 'b']) {
      expect(screen.getByText(`Title ${id}`)).toBeTruthy()
      act(() => vi.advanceTimersByTime(TOAST_MS))
    }
    expect(screen.queryByRole('button')).toBeNull()
  })

  it('a repeated poll result adds and toasts nothing', async () => {
    vi.useRealTimers()
    const h = renderSession()
    await enterAsGuest(h)
    vi.useFakeTimers()
    render(<NotificationToastHost notifications={h.session().notifications} />)
    act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [notif('a')] }))
    act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [notif('a')] }))
    expect(h.session().notifications.list).toHaveLength(1)
    expect(screen.getByText('Title a')).toBeTruthy()
    act(() => vi.advanceTimersByTime(TOAST_MS))
    expect(screen.queryByRole('button', { name: /Title a/ })).toBeNull()
  })

  it('keeps the list to the size of the full fetch as new ones arrive', async () => {
    vi.useRealTimers()
    const h = renderSession()
    await enterAsGuest(h)
    const old = Array.from({ length: NOTIFICATIONS_KEPT }, (_, i) => notif(`old${i}`, { timestamp: String(Date.now() - (i + 10) * 60_000) }))
    act(() => h.driver.emit({ kind: 'notifications', notifications: old }))
    act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [notif('new1'), notif('new2')] }))
    const ids = h.session().notifications.list.map((n) => n.id)
    expect(ids).toHaveLength(NOTIFICATIONS_KEPT)
    expect(ids.slice(0, 2).sort()).toEqual(['new1', 'new2'])
    expect(ids).not.toContain(`old${NOTIFICATIONS_KEPT - 1}`)
  })
})

describe('a stream-started toast', () => {
  it('joins the stream and opens the community chat', () => {
    const s = fakeSession()
    const voiceChat = { ...s.voiceChat, act: vi.fn() }
    const chat = { ...s.chat, openCommunity: vi.fn() }
    render(<NotificationToastHost notifications={s.notifications} voiceChat={voiceChat} chat={chat} />)
    act(() => queueNotificationToasts([notif('v', { type: 'community_voice_chat_started', metadata: { communityId: 'c5', communityName: 'Toxic Events', thumbnailUrl: 'https://example.com/t.png' } })]))
    act(() => screen.getByRole('button').click())
    expect(voiceChat.act).toHaveBeenCalledWith({ op: 'joinCommunityCall', communityId: 'c5' })
    expect(chat.openCommunity).toHaveBeenCalledWith({ id: 'c5', name: 'Toxic Events', thumbnail: 'https://example.com/t.png', role: 'member' })
    expect(s.notifications.toggle).not.toHaveBeenCalled()
  })
})

describe('event notification toasts', () => {
  const event = (id: string) => notif(id, { type: 'events_started', metadata: { title: `Event ${id}`, description: 'The community event has started.' } })

  it('draws an event as the floating EventEntry', () => {
    host()
    act(() => queueNotificationToasts([event('a')]))
    expect(screen.getByText('Event a').closest('[data-event-entry]')).toHaveAttribute('data-event-entry', 'floating')
  })

  it('opens the notifications panel from the toast and shows the next one', () => {
    const n = host()
    act(() => queueNotificationToasts([event('a'), event('b')]))
    act(() => screen.getByRole('button', { name: /^Event a/ }).click())
    expect(vi.mocked(n.toggle)).toHaveBeenCalledTimes(1)
    expect(screen.getByText('Event b')).toBeTruthy()
  })

  it('dismisses the toast without opening the panel and shows the next one', () => {
    const n = host()
    act(() => queueNotificationToasts([event('a'), event('b')]))
    act(() => screen.getByRole('button', { name: 'Dismiss notification' }).click())
    expect(vi.mocked(n.toggle)).not.toHaveBeenCalled()
    expect(screen.queryByText('Event a')).toBeNull()
    expect(screen.getByText('Event b')).toBeTruthy()
  })
})

