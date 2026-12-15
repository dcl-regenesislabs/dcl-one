// DOMAIN: the session's friend counts — what the passport header shows as "N Friends". The page
// asks the scene for one player's count and keeps the answers by lowercase address.

import { describe, expect, it } from 'vitest'
import { act, waitFor } from '@testing-library/react'
import { renderSession } from '../harness'

describe('session friend counts', () => {
  it('asks the scene for a player\'s count', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    act(() => h.session().friends.loadFriendCount('0xABC'))
    expect(h.driver.sent).toContainEqual({ kind: 'getFriendCount', address: '0xABC' })
  })

  it('keeps each answer by lowercase address and the newest one for a player', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    expect(h.session().friends.friendCounts).toEqual({})
    act(() => h.driver.emit({ kind: 'friendCount', address: '0xABC', total: 34 }))
    act(() => h.driver.emit({ kind: 'friendCount', address: '0xdef', total: 0 }))
    expect(h.session().friends.friendCounts).toEqual({ '0xabc': 34, '0xdef': 0 })
    act(() => h.driver.emit({ kind: 'friendCount', address: '0xabc', total: 35 }))
    expect(h.session().friends.friendCounts['0xabc']).toBe(35)
  })

  it('keeps the same record when an answer repeats the count it holds', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    act(() => h.driver.emit({ kind: 'friendCount', address: '0xabc', total: 34 }))
    const held = h.session().friends.friendCounts
    act(() => h.driver.emit({ kind: 'friendCount', address: '0xABC', total: 34 }))
    expect(h.session().friends.friendCounts).toBe(held)
  })
})
