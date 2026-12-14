import { describe, it, expect } from 'vitest'
import { act, waitFor } from '@testing-library/react'
import type { FeatureFlag } from '@explorer-core/engine/protocol'
import { flaggedTips, LOADING_TIPS_FLAG } from '../../features/session/loadingTips'
import { renderSession } from '../harness'

const LIVE = JSON.stringify({
  newUsers: { displayed: ['say_hi', 'live_now', 'add_friends', 'make_move'] },
  returningUsers: { displayed: ['take_shot', 'hang_out', 'your_people', 'earn_badges', 'live_now'] }
})

function tipsFlag(variant: string, enabled: boolean, type: string, value: string): FeatureFlag {
  return { name: LOADING_TIPS_FLAG, on: true, variant: { name: variant, enabled, payload: { type, value } } }
}

describe('the loading tips flag', () => {
  it('reads both audiences in their order, from a JSON payload in any case', () => {
    expect(flaggedTips(tipsFlag('tips', true, 'JSON', LIVE))).toEqual({
      newUsers: ['say_hi', 'live_now', 'add_friends', 'make_move'],
      returningUsers: ['take_shot', 'hang_out', 'your_people', 'earn_badges', 'live_now']
    })
  })

  it('leaves an audience out as empty', () => {
    const value = JSON.stringify({ returningUsers: { displayed: ['hang_out'] }, other: 1 })
    expect(flaggedTips(tipsFlag('tips', true, 'json', value))).toEqual({ newUsers: [], returningUsers: ['hang_out'] })
  })

  it('lists none for another or disabled variant, no payload, or one it cannot read', () => {
    expect(flaggedTips(undefined)).toBeNull()
    expect(flaggedTips({ name: LOADING_TIPS_FLAG, on: false, variant: null })).toBeNull()
    expect(flaggedTips(tipsFlag('main', true, 'json', LIVE))).toBeNull()
    expect(flaggedTips(tipsFlag('tips', false, 'json', LIVE))).toBeNull()
    expect(flaggedTips(tipsFlag('tips', true, 'string', LIVE))).toBeNull()
    expect(flaggedTips(tipsFlag('tips', true, 'json', ''))).toBeNull()
    expect(flaggedTips(tipsFlag('tips', true, 'json', '{'))).toBeNull()
    expect(flaggedTips(tipsFlag('tips', true, 'json', '[]'))).toBeNull()
    // read whole, as unity-explorer does: one malformed audience drops both
    const bad = JSON.stringify({ newUsers: { displayed: [1] }, returningUsers: { displayed: ['hang_out'] } })
    expect(flaggedTips(tipsFlag('tips', true, 'json', bad))).toBeNull()
    const noPayload: FeatureFlag = { name: LOADING_TIPS_FLAG, on: true, variant: { name: 'tips', enabled: true, payload: null } }
    expect(flaggedTips(noPayload)).toBeNull()
  })
})

describe('loading tips from the feature flags', () => {
  async function asked(h: ReturnType<typeof renderSession>): Promise<{ requestId: number; names: string[] }> {
    await waitFor(() => expect(h.driver.sent.some((m) => m.kind === 'getFeatureFlags')).toBe(true))
    const asks = h.driver.sent.filter((m) => m.kind === 'getFeatureFlags')
    expect(asks).toHaveLength(1)
    return asks[0] as { requestId: number; names: string[] }
  }

  it('asks the engine for the tips flag once and keeps the tips it lists', async () => {
    const h = renderSession()
    const ask = await asked(h)
    expect(ask.names).toEqual([LOADING_TIPS_FLAG])
    expect(h.session().loadingTips).toBeNull()
    act(() => h.driver.emit({ kind: 'featureFlags', requestId: ask.requestId, flags: [tipsFlag('tips', true, 'json', LIVE)] }))
    await waitFor(() => expect(h.session().loadingTips?.newUsers).toEqual(['say_hi', 'live_now', 'add_friends', 'make_move']))
  })

  // The overlay's built-in tips for no list are in loadingScreen.test.tsx.
  it('takes a flag listing none as the answer: it does not ask again, and keeps no tips', async () => {
    const h = renderSession()
    const ask = await asked(h)
    act(() => h.driver.emit({ kind: 'featureFlags', requestId: ask.requestId, flags: [{ name: LOADING_TIPS_FLAG, on: false, variant: null }] }))
    // a late answer to the same request changes nothing: the request is settled
    act(() => h.driver.emit({ kind: 'featureFlags', requestId: ask.requestId, flags: [tipsFlag('tips', true, 'json', LIVE)] }))
    expect(h.session().loadingTips).toBeNull()
    expect(h.driver.sent.filter((m) => m.kind === 'getFeatureFlags')).toHaveLength(1)
  })
})
