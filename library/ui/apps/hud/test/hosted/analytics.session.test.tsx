// DOMAIN: the session's analytics call sites — the sign-in flow reports the screens and clicks
// mobile's lobby does, in order, with the same property shapes (queued; no engine is attached).

import { afterEach, describe, expect, it } from 'vitest'
import { act, waitFor } from '@testing-library/react'
import { pending, sessionId } from '@explorer-core/lib/analytics'
import type { Setting } from '@explorer-core/engine/protocol'
import { FakeDriver, renderSession } from '../harness'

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
    expect(h.session().login.authenticated).toBe(false)
    act(() => h.session().login.exploreAsGuest())
    await waitFor(() => expect(h.session().phase).toBe('lobby'))
    await waitFor(() => expect(h.session().login.busy).toBe(false))
    expect(h.session().login.authenticated).toBe(true)

    expect(names(from)).toEqual(['Screen Viewed:ACCOUNT_HOME', 'Click Button:PLAY_GUEST', 'Screen Viewed:AUTH_SUCCESS', 'Screen Viewed:LOBBY'])
    expect(events('Screen Viewed', from).find((e) => e.properties.screen_name === 'AUTH_SUCCESS')?.properties).toEqual({ screen_name: 'AUTH_SUCCESS', extra_properties: '{"login_type":"guest"}', session_id: sessionId() })
    expect(events('auth_completed', from).map((e) => e.properties.is_cached)).toEqual([false])
    expect(events('entry_screen', from).map((e) => e.preAuth)).toEqual([true])
    expect(events('login_requested', from).map((e) => e.preAuth)).toEqual([true])
    expect(events('logged_in', from).map((e) => e.properties.method)).toEqual(['GUEST'])
    expect(events('logged_in_cached', from)).toEqual([])
  })

  it('continues a verified email login in the browser without counting a new login request', async () => {
    class BrowserDriver extends FakeDriver {
      loginNew(): Promise<void> {
        this.calls.push('loginNew')
        return new Promise(() => {})
      }
    }
    const h = renderSession({ userId: null }, new BrowserDriver())
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    const from = pending().length
    act(() => h.session().login.startWithAccount(undefined, { afterEmailVerification: true }))
    expect(h.driver.calls).toContain('loginNew')
    h.driver.emit({ kind: 'loginCode', code: 'ABCD' })

    expect(names(from)).not.toContain('Click Button:SIGN_IN')
    expect(events('login_requested', from)).toEqual([])
    expect(events('verification_requested', from).map((entry) => entry.preAuth)).toEqual([true])
    expect(events('auth_completed', from)).toEqual([])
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

  it('marks a confirmed block without changing the historical click payload', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    const from = pending().length

    act(() => h.session().friends.act('block', '0xFRIEND'))
    expect(events('Block User', from).map((e) => e.properties)).toEqual([
      { receiver_id: '0xfriend', is_friend: false, session_id: sessionId() }
    ])
    expect(events('block_user', from)).toEqual([])

    h.driver.emit({ kind: 'friendActionDone', op: 'block', address: '0xFRIEND' })
    expect(events('block_user', from).map((e) => e.properties)).toEqual([
      { action_confirmed: true, session_id: sessionId() }
    ])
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

  it('records support opened from startup as pre-auth at the time of the click', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    const from = pending().length

    act(() => h.session().nav('support', { preAuth: true }))
    expect(h.driver.last('navAction')).toEqual({ kind: 'navAction', action: 'support' })
    expect(events('open_support', from)[0]).toMatchObject({ preAuth: true, properties: { session_id: sessionId() } })
  })

  it('reports an emote wheel assignment without reporting playback', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    const urn = 'urn:decentraland:off-chain:base-emotes:wave'
    h.driver.emit({ kind: 'emotes', emotes: [{ slot: 0, urn, name: 'Wave' }] })
    const from = pending().length

    act(() => h.session().emotes.equip(3, urn))
    act(() => h.session().emotes.equip(3, urn))
    expect(h.driver.last('equipEmote')).toEqual({ kind: 'equipEmote', slot: 3, urn })
    expect(h.session().emotes.list[0].slot).toBe(3)
    expect(events('used_emote', from)).toEqual([])
    expect(events('equipped_emote', from).map((e) => e.properties)).toEqual([
      { item_id: urn, is_base: true, name: 'Wave', emote_index: 3, source: 'backpack', session_id: sessionId() }
    ])
  })

  it('keeps the settings setter stable and checks the latest language snapshot', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    const set = h.session().settings.set
    const language: Setting = {
      name: 'Language', value: 0, default: 0, category: 'General', description: '',
      minValue: 0, maxValue: 2, stepSize: 1, disabled: false,
      namedVariants: ['System', 'English', 'Spanish'].map((name) => ({ name, description: '' }))
    }
    const from = pending().length

    h.driver.emit({ kind: 'settings', settings: [language] })
    expect(h.session().settings.set).toBe(set)
    act(() => set('Language', 1))
    h.driver.emit({ kind: 'settings', settings: [{ ...language, value: 1 }] })
    expect(h.session().settings.set).toBe(set)
    act(() => set('Language', 1))
    act(() => set('Language', 2))

    expect(h.driver.last('setSetting')).toEqual({ kind: 'setSetting', name: 'Language', value: 2 })
    expect(events('choose_preferred_language', from).map((e) => e.properties.language_chosen)).toEqual(['English', 'Spanish'])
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
