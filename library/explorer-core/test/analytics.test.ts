import { expectConsoleOutput } from './console'
// DOMAIN: the page→engine analytics handoff — events are stamped when they happen, wait for the
// engine's console, leave together as `/track <base64 batch>`, and a rejected send keeps them.

import { beforeEach, describe, expect, it, vi } from 'vitest'
import { attachEngine, dropAttributionParams, encodeBatch, listenForGoogleTag, pending, screenViewed, sessionId, track, type QueuedEvent } from '../lib/analytics'
import { PREF, setPref } from '../lib/prefs'
import { authLoginUrl } from '../features/auth/sso'

function decodeLine(line: string): QueuedEvent[] {
  const [command, payload] = line.split(' ')
  expect(command).toBe('/track')
  return JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(payload), (c) => c.charCodeAt(0)))) as QueuedEvent[]
}

describe('page analytics', () => {
  beforeEach(() => setPref(PREF.analyticsQueue, ''))

  it('stamps each event with its time and session, holds it until the engine is attached, then hands everything over at once', async () => {
    const from = pending().length
    screenViewed('ACCOUNT_HOME')
    track('App Opened', { start_kind: 'cold' })
    const queued = pending().slice(from)
    expect(queued.map((e) => e.event)).toEqual(['Screen Viewed', 'App Opened'])
    expect(queued[0].properties).toEqual({ screen_name: 'ACCOUNT_HOME', session_id: sessionId() })
    expect(() => new Date(queued[0].timestamp).toISOString()).not.toThrow()

    const lines: string[] = []
    attachEngine((line) => {
      lines.push(line)
      return Promise.resolve('queued 2')
    })
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(lines).toHaveLength(1)
    expect(decodeLine(lines[0]).map((e) => e.event)).toEqual(queued.map((e) => e.event))
    expect(pending().slice(from)).toEqual([])
  })

  it('keeps a rejected send, in order and under the same ids, for the next one', async () => {
    expectConsoleOutput('debug', [['[analytics] send failed, kept', 1, new Error('no console')]])
    const sent: QueuedEvent[][] = []
    let rejectOnce = true
    attachEngine((line) => {
      sent.push(decodeLine(line))
      if (!rejectOnce) return Promise.resolve('queued')
      rejectOnce = false
      return Promise.reject(new Error('no console'))
    })
    track('Click Button', { button_text: 'a' }, { preAuth: true })
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(pending().map((e) => e.properties.button_text)).toEqual(['a'])
    track('Click Button', { button_text: 'b' })
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(sent.map((batch) => batch.map((e) => e.properties.button_text))).toEqual([['a'], ['a', 'b']])
    expect(sent[1].map((e) => e.preAuth)).toEqual([true, undefined])
    expect(sent[1][0].messageId).toBe(sent[0][0].messageId)
    expect(sent[1][0].messageId).toMatch(/^[0-9a-f-]{36}$/)
    expect(sent[1][1].messageId).not.toBe(sent[1][0].messageId)
    expect(pending()).toEqual([])
  })

  it('restores a persisted queue, leaving out an entry that is not a timed event', async () => {
    const at = '2026-07-02T13:38:08.243Z'
    setPref(
      PREF.analyticsQueue,
      JSON.stringify([
        { event: 'Screen Viewed', properties: { screen_name: 'LOBBY' }, timestamp: at },
        { event: 'Screen Viewed', properties: { screen_name: 'UNDATED' }, timestamp: 'yesterday' },
        { event: 'Screen Viewed', properties: null, timestamp: at },
        'not an event'
      ])
    )
    vi.resetModules()
    const restored = await import('../lib/analytics')
    expect(restored.pending().map((e) => e.properties.screen_name)).toEqual(['LOBBY'])
  })

  it('marks restored events across an auth redirect and preserves the marker on retry', async () => {
    const at = '2026-07-02T13:38:08.243Z'
    history.replaceState(null, '', '/?analyticsSession=continued')
    try {
      setPref(PREF.analyticsQueue, JSON.stringify([
        { event: 'Screen Viewed', properties: { screen_name: 'LEGACY' }, timestamp: at },
        { event: 'Screen Viewed', properties: { screen_name: 'SAME_SESSION', session_id: 'continued' }, timestamp: at, restored: false }
      ]))
      vi.resetModules()
      const analytics = await import('../lib/analytics')
      expect(analytics.sessionId()).toBe('continued')
      expect(analytics.pending().map((e) => e.restored)).toEqual([true, true])

      expectConsoleOutput('debug', [['[analytics] send failed, kept', 2, new Error('no console')]])
      const sent: QueuedEvent[][] = []
      analytics.attachEngine((line) => {
        sent.push(decodeLine(line))
        return sent.length === 1 ? Promise.reject(new Error('no console')) : Promise.resolve('queued')
      })
      await vi.waitFor(() => expect(analytics.pending()).toHaveLength(2))
      analytics.track('Click Button')

      expect(sent[1].map((e) => [e.event, e.restored])).toEqual([
        ['Screen Viewed', true],
        ['Screen Viewed', true],
        ['Click Button', undefined]
      ])
      expect(sent[1][1].properties.session_id).toBe('continued')
    } finally {
      history.replaceState(null, '', '/')
    }
  })

  it('encodes a batch as one base64 token of its JSON', () => {
    const batch: QueuedEvent[] = [{ event: 'Screen Viewed', properties: { screen_name: 'LOBBY', note: 'ñ' }, timestamp: 't' }]
    const token = encodeBatch(batch)
    expect(token).not.toMatch(/\s/)
    expect(decodeLine(`/track ${token}`)).toEqual(batch)
  })

  it('carries the entry UTMs on the sign-in link, after the return address', () => {
    expect(authLoginUrl('https://play.decentraland.org/?realm=main', [['utm_source', 'ads'], ['utm_campaign', 'q4 launch']])).toBe(
      '/auth/login?redirectTo=https%3A%2F%2Fplay.decentraland.org%2F%3Frealm%3Dmain&utm_source=ads&utm_campaign=q4%20launch'
    )
    expect(authLoginUrl('https://play.decentraland.org/', [])).toBe('/auth/login?redirectTo=https%3A%2F%2Fplay.decentraland.org%2F')
  })

  it('takes the attribution params and the resumed session off the address bar, keeping the rest', () => {
    history.replaceState(null, '', '/?realm=main&utm_source=ads&gclid=g1&fbclid=f1&anon_user_id=abc&analyticsSession=s1&position=0,0')
    dropAttributionParams()
    expect(location.search).toBe('?realm=main&position=0,0')
    dropAttributionParams()
    expect(location.search).toBe('?realm=main&position=0,0')
    history.replaceState(null, '', '/')
  })

  it("sends GA4's ids from the shell's google tag as Google Tag Linked, and nothing else it gets", async () => {
    const lines: string[] = []
    attachEngine((line) => {
      lines.push(line)
      return Promise.resolve('queued')
    })
    listenForGoogleTag()
    // jsdom's window is its own parent, the shell's place
    const post = (data: unknown, origin = location.origin): void => {
      window.dispatchEvent(new MessageEvent('message', { data, origin, source: window }))
    }
    post({ type: 'bevy-shell:google-tag', client_id: '123.456', session_id: '1792673220' })
    post({ type: 'bevy-shell:google-tag', client_id: '7.8', session_id: null })
    post({ type: 'bevy-shell:google-tag', client_id: '' })
    post({ type: 'bevy-shell:url', search: '' })
    post({ type: 'bevy-shell:google-tag', client_id: '9.9' }, 'https://evil.example')
    await new Promise((resolve) => setTimeout(resolve, 0))
    const sent = lines.flatMap(decodeLine)
    expect(sent.map((e) => [e.event, e.properties])).toEqual([
      ['Google Tag Linked', { ga_client_id: '123.456', ga_session_id: '1792673220', session_id: sessionId() }],
      ['Google Tag Linked', { ga_client_id: '7.8', ga_session_id: null, session_id: sessionId() }]
    ])
  })

  it('repeats a valid invite referrer from redirectTo onto the auth login URL', () => {
    const mixed = '0xAbCdEf0123456789abcdef0123456789ABCDEF01'
    const url = new URL(authLoginUrl(`https://play.example/?referrer=${mixed}`, []), 'https://play.example')
    expect(url.searchParams.get('referrer')).toBe(mixed.toLowerCase())
    const bad = new URL(authLoginUrl('https://play.example/?referrer=not-an-address', []), 'https://play.example')
    expect(bad.searchParams.has('referrer')).toBe(false)
  })
})
