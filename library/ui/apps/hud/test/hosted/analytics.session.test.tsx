// DOMAIN: the session's analytics call sites — the sign-in flow reports the screens and clicks
// mobile's lobby does, in order, with the same property shapes (queued; no engine is attached).

import { afterEach, describe, expect, it } from 'vitest'
import { act, waitFor } from '@testing-library/react'
import { pending, sessionId } from '@explorer-core/lib/analytics'
import type { Setting } from '@explorer-core/engine/protocol'
import { renderSession } from '../harness'

const entryUrl = location.pathname + location.search
afterEach(() => history.replaceState(null, '', entryUrl))

const names = (from: number): string[] =>
  pending()
    .slice(from)
    .filter((e) => e.event === 'Click Button' || e.event === 'Screen Viewed')
    .map((e) => `${e.event}:${String(e.properties.button_text ?? e.properties.screen_name)}`)

const events = (name: string, from: number) => pending().slice(from).filter((e) => e.event === name)

describe('session analytics', () => {
  it('play as guest: ACCOUNT_HOME → Click PLAY_GUEST → AUTH_SUCCESS guest → LOBBY', async () => {
    const from = pending().length
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    act(() => h.session().login.exploreAsGuest())
    await waitFor(() => expect(h.session().phase).toBe('lobby'))
    await waitFor(() => expect(h.session().login.busy).toBe(false))

    expect(names(from)).toEqual(['Screen Viewed:ACCOUNT_HOME', 'Click Button:PLAY_GUEST', 'Screen Viewed:AUTH_SUCCESS', 'Screen Viewed:LOBBY'])
    expect(events('Screen Viewed', from).find((e) => e.properties.screen_name === 'AUTH_SUCCESS')?.properties).toEqual({ screen_name: 'AUTH_SUCCESS', extra_properties: '{"login_type":"guest"}', session_id: sessionId() })
    expect(events('auth_completed', from).map((e) => e.properties.is_cached)).toEqual([false])
    expect(events('logged_in', from).map((e) => e.properties.method)).toEqual(['GUEST'])
    expect(events('logged_in_cached', from)).toEqual([])
  })

  it('a friend request reports the receiver', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    act(() => h.session().login.exploreAsGuest())
    await waitFor(() => expect(h.session().phase).toBe('lobby'))
    act(() => h.session().friends.act('request', '0xFRIEND'))

    const last = pending()[pending().length - 1]
    expect(last.event).toBe('Friend Request')
    expect(last.properties).toEqual({ receiver_id: '0xfriend', session_id: sessionId() })
  })

  it('a restored account reports cached login once even if welcome repeats', async () => {
    const from = pending().length
    const h = renderSession({ userId: '0x1234' })
    await waitFor(() => expect(h.driver.calls).toContain('jumpIn'))
    await waitFor(() => expect(h.session().login.busy).toBe(false))
    for (let i = 0; i < 2; i++) h.driver.emit({ kind: 'welcome', terms: false, newProfile: false })

    expect(events('auth_completed', from).map((e) => e.properties.is_cached)).toEqual([true])
    expect(events('logged_in_cached', from).map((e) => e.properties.is_new_account)).toEqual([false])
    expect(events('logged_in', from)).toEqual([])
  })

  it('only a successful friendship result reports the Unity event once', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    const from = pending().length

    act(() => h.session().friends.act('request', '0xFRIEND'))
    h.driver.emit({ kind: 'friendActionFailed', op: 'request', address: '0xFRIEND', error: 'failed' })
    expect(events('friend_request_sent', from)).toEqual([])

    act(() => h.session().friends.act('request', '0xFRIEND'))
    h.driver.emit({ kind: 'friendActionDone', op: 'request', address: '0xFRIEND' })
    h.driver.emit({ kind: 'friendActionDone', op: 'request', address: '0xFRIEND' })
    expect(events('friend_request_sent', from).map((e) => e.properties)).toEqual([{ session_id: sessionId() }])
  })

  it('distinguishes a new conversation from reopening a tab', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    const from = pending().length

    act(() => h.session().chat.openConversation('0xFRIEND'))
    act(() => h.session().chat.openConversation('0xFRIEND'))
    act(() => h.session().chat.closeConversation('0xFRIEND'))
    act(() => h.session().chat.closeConversation('0xFRIEND'))

    expect(events('chat_conversation_opened', from).map((e) => e.properties.was_already_open)).toEqual([false, true])
    expect(events('chat_conversation_closed', from)).toHaveLength(1)
  })

  it('reports the confirmed graphics settings once per measured change', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    const from = pending().length

    const resolution: Setting = {
      name: 'Render Resolution', value: 100, default: 100, category: 'Performance', description: '',
      minValue: 50, maxValue: 100, namedVariants: [], stepSize: 10, disabled: false
    }
    const preset: Setting = {
      ...resolution, name: 'Graphics Preset', value: 1, default: 1, minValue: 0, maxValue: 3,
      namedVariants: ['Low', 'Medium', 'High', 'Custom'].map((name) => ({ name, description: '' })),
      stepSize: 1
    }

    h.driver.emit({ kind: 'settings', settings: [] })
    h.driver.emit({ kind: 'settings', settings: [preset, resolution] })
    h.driver.emit({ kind: 'settings', settings: [preset, resolution] })
    h.driver.emit({ kind: 'settings', settings: [{ ...preset, value: 3 }, { ...resolution, value: 80 }] })

    expect(events('quality_settings_report', from).map((event) => event.properties)).toEqual([
      { preset: 'Medium', resolution_scale: 1, session_id: sessionId() },
      { preset: 'Custom', resolution_scale: 0.8, session_id: sessionId() }
    ])
  })
})
