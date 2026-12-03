import { describe, it, expect, afterEach } from 'vitest'
import { act, render, screen, waitFor } from '@testing-library/react'
import type { AppNotification } from '@explorer-core/engine/protocol'
import { PopupHost, resetPopups } from '../../design'
import { clearGiftPopups } from '../../features/gifting/GiftReceivedPopup'
import { NotificationToastHost, clearNotificationToasts } from '../../features/notifications/NotificationToast'
import { clearRewardPopups } from '../../features/rewards/RewardPopup'
import { renderSession, enterAsGuest } from '../harness'

// The popup itself is tested in ./giftReceived.test.tsx; these drive the session that opens it.
const SENDER = '0x1234567890abcdef1234567890abcdef12345678'

const gift = (id: string): AppNotification => ({
  id,
  type: 'transfer_received',
  timestamp: String(Date.now()),
  read: false,
  metadata: { senderAddress: SENDER, receiverAddress: '0x' + '9'.repeat(40) }
})

const close = (): void => act(() => screen.getByRole('button', { name: 'CLOSE' }).click())

afterEach(() => {
  act(() => {
    clearGiftPopups()
    clearRewardPopups()
    clearNotificationToasts()
    resetPopups()
  })
})

describe('gift popups in the session', () => {
  it('a polled gift opens the popup; the first load does not', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    render(<PopupHost />)
    act(() => h.driver.emit({ kind: 'notifications', notifications: [gift('old')] }))
    expect(screen.queryByRole('dialog')).toBeNull()
    act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [gift('new')] }))
    expect(screen.getByRole('dialog').textContent).toContain('ON ITS WAY TO YOUR BACKPACK')
  })

  it('a backlog toasts its gift and reward and opens no popup', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    render(<PopupHost />)
    render(<NotificationToastHost notifications={h.session().notifications} />)
    const reward: AppNotification = { id: 'r', type: 'reward_in_progress', timestamp: String(Date.now()), read: false, metadata: { tokenName: 'Hat' } }
    act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [gift('old')], backlog: true }))
    expect(screen.getByRole('button', { name: /Gift received/ })).toBeTruthy()
    act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [reward], backlog: true }))
    expect(screen.queryByRole('dialog')).toBeNull()
    act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [gift('new')] }))
    expect(screen.getAllByRole('dialog')).toHaveLength(1)
  })

  it('gifts from two separate polls open one after another', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    render(<PopupHost />)
    act(() => h.driver.emit({ kind: 'notifications', notifications: [] }))
    act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [gift('a')] }))
    act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [gift('b')] }))
    expect(screen.getAllByRole('dialog')).toHaveLength(1)
    close()
    expect(screen.getAllByRole('dialog')).toHaveLength(1)
    close()
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('a reward and a gift from one poll open one after another', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    render(<PopupHost />)
    const reward: AppNotification = { id: 'r', type: 'reward_in_progress', timestamp: String(Date.now()), read: false, metadata: { tokenName: 'Hat' } }
    act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [gift('a'), reward] }))
    expect(screen.getAllByRole('dialog')).toHaveLength(1)
    expect(screen.getByRole('dialog', { name: 'New Item Unlocked!' })).toBeTruthy()
    act(() => screen.getByRole('button', { name: 'COLLECT' }).click())
    expect(screen.getAllByRole('dialog')).toHaveLength(1)
    expect(screen.getByRole('dialog').textContent).toContain('ON ITS WAY TO YOUR BACKPACK')
    close()
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('the toast of the gift on screen opens no second popup', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    render(<PopupHost />)
    render(<NotificationToastHost notifications={h.session().notifications} />)
    act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [gift('a')] }))
    act(() => screen.getByRole('button', { name: /Gift received/ }).click())
    expect(screen.getAllByRole('dialog')).toHaveLength(1)
    close()
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('logout closes the gift on screen and drops the ones waiting', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    render(<PopupHost />)
    act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [gift('a'), gift('b')] }))
    expect(screen.getByRole('dialog')).toBeTruthy()
    await act(async () => h.session().logout())
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  })

  it('opens nothing with the HUD hidden', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    render(<PopupHost />)
    const search = location.search
    history.replaceState(null, '', '?hud=0')
    try {
      act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [gift('a')] }))
      expect(screen.queryByRole('dialog')).toBeNull()
    } finally {
      history.replaceState(null, '', search || location.pathname)
    }
  })

  it('a gift already in the list opens nothing when polled again', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    render(<PopupHost />)
    act(() => h.driver.emit({ kind: 'notifications', notifications: [gift('a')] }))
    act(() => h.driver.emit({ kind: 'notificationsNew', notifications: [gift('a')] }))
    expect(screen.queryByRole('dialog')).toBeNull()
  })
})
