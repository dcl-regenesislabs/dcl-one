import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { render, screen, act, within } from '@testing-library/react'
import { FRIEND_ONLINE_MS, FriendOnlineToastHost, toastFriendOnline } from '../features/friends/FriendOnlineToasts'
import { resetProfileStore, seedProfiles } from '../features/session/profileStore'

const ADA = '0x' + 'a'.repeat(36) + '1234'
const BOB = '0x' + 'b'.repeat(36) + '5678'

// The picture is skipped: without an image it draws the name's initial as text.
const pills = (): string[] =>
  screen.queryAllByRole('status').map((t) =>
    Array.from(t.children)
      .slice(1)
      .map((c) => c.textContent ?? '')
      .join('')
  )

beforeEach(() => {
  vi.useFakeTimers()
  resetProfileStore()
})
afterEach(() => {
  act(() => {
    vi.runAllTimers()
  })
  vi.useRealTimers()
})

describe('the friend-online pills', () => {
  it('shows an unclaimed name with the end of its address', () => {
    seedProfiles([{ address: ADA, name: 'Ada', claimed: false }])
    const { container } = render(<FriendOnlineToastHost />)
    act(() => toastFriendOnline(ADA))
    expect(pills()).toEqual(['Ada#1234Is Online'])
    expect(container.querySelector('[aria-live="polite"]')).not.toBeNull()
  })

  it('shows a claimed name without the address', () => {
    seedProfiles([{ address: BOB, name: 'Bob', claimed: true }])
    render(<FriendOnlineToastHost />)
    act(() => toastFriendOnline(BOB))
    expect(pills()).toEqual(['BobIs Online'])
    expect(within(screen.getByRole('status')).queryByLabelText('Official')).toBeNull()
  })

  it('stacks them in arrival order and takes each down after its own time', () => {
    seedProfiles([
      { address: ADA, name: 'Ada', claimed: true },
      { address: BOB, name: 'Bob', claimed: true }
    ])
    render(<FriendOnlineToastHost />)
    act(() => toastFriendOnline(ADA))
    act(() => {
      vi.advanceTimersByTime(2000)
    })
    act(() => toastFriendOnline(BOB))
    expect(pills()).toEqual(['AdaIs Online', 'BobIs Online'])
    act(() => {
      vi.advanceTimersByTime(FRIEND_ONLINE_MS - 2000)
    })
    expect(pills()).toEqual(['BobIs Online'])
    act(() => {
      vi.advanceTimersByTime(2000)
    })
    expect(pills()).toEqual([])
  })
})
