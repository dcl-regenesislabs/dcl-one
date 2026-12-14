// The launch values the gate no longer asks about (lib/launchAllowed.ts): exact pairs only, added
// only for rows the gate may remember, and forgotten on request.
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { UntrustedParam } from '../hostContract'
import {
  allowLaunchValues,
  allowedLaunchValues,
  canRememberLaunchValue,
  forgetLaunchValues,
  isLaunchValueAllowed,
  resetLaunchAllowed,
  subscribeAllowedLaunchValues
} from '../lib/launchAllowed'
import { PREF, getPref, setPref } from '../lib/prefs'

const row = (name: string, value: string, canRemember = true): UntrustedParam => ({ name, value, warning: 'w', canRemember })
const REALM = row('realm', 'https://realm.example.test')

beforeEach(() => {
  localStorage.clear()
  resetLaunchAllowed()
})

describe('the launch values the player always allows', () => {
  it('allows nothing until the player says so', () => {
    expect(isLaunchValueAllowed(REALM)).toBe(false)
    expect(allowedLaunchValues()).toEqual([])
  })

  it('remembers the exact pair and nothing near it', () => {
    allowLaunchValues([REALM])
    expect(isLaunchValueAllowed(REALM)).toBe(true)
    // another value of the same param, the same value under another param, and near spellings
    for (const other of [
      row('realm', 'https://other.example.test'),
      row('catalyst', 'https://realm.example.test'),
      row('realm', 'https://realm.example.test/'),
      row('realm', 'https://REALM.example.test'),
      row('realm', 'https://realm.example.test.evil.example')
    ]) {
      expect(isLaunchValueAllowed(other), `${other.name}=${other.value}`).toBe(false)
    }
  })

  it('keeps the pairs across a reload, in the stored values', () => {
    allowLaunchValues([REALM, row('catalyst', 'https://peer.example.test')])
    expect(JSON.parse(getPref(PREF.launchAllowed) ?? 'null')).toEqual([
      ['realm', 'https://realm.example.test'],
      ['catalyst', 'https://peer.example.test']
    ])
    resetLaunchAllowed()
    expect(isLaunchValueAllowed(REALM)).toBe(true)
  })

  it('never remembers a row the gate may not remember, and never passes one', () => {
    const sceneJs = row('sceneJs', 'on', false)
    allowLaunchValues([sceneJs, { name: 'gateway', value: 'not a url', warning: 'w' }])
    expect(allowedLaunchValues()).toEqual([])
    expect(getPref(PREF.launchAllowed)).toBe(null)
    // even with the pair in the store, by whatever hand
    setPref(PREF.launchAllowed, JSON.stringify([['sceneJs', 'on']]))
    resetLaunchAllowed()
    expect(isLaunchValueAllowed(sceneJs)).toBe(false)
  })

  it('never remembers a cleartext address off this machine, and never passes one', () => {
    const cleartext = [
      row('realm', 'http://192.168.1.20:8000'),
      row('contentServer', 'http://dev.example.test/content'),
      row('catalyst', 'HTTP://peer.example.test'),
      row('socialRpc', 'ws://social.example.test')
    ]
    for (const param of cleartext) expect(canRememberLaunchValue(param), param.value).toBe(false)
    allowLaunchValues(cleartext)
    expect(allowedLaunchValues()).toEqual([])
    // even with the pair in the store, by whatever hand
    setPref(PREF.launchAllowed, JSON.stringify(cleartext.map((param) => [param.name, param.value])))
    resetLaunchAllowed()
    for (const param of cleartext) expect(isLaunchValueAllowed(param), param.value).toBe(false)
    // an encrypted address, this machine, and a value that is no address
    for (const param of [
      row('realm', 'https://realm.example.test'),
      row('socialRpc', 'wss://social.example.test'),
      row('realm', 'http://localhost:8000'),
      row('realm', 'http://127.0.0.1:8000'),
      row('realm', 'http://[::1]:8000'),
      row('pulseServer', 'pulse.example.test:4433'),
      row('baseDomain', 'example.test'),
      row('pulseCertificateHash', 'abc')
    ]) {
      expect(canRememberLaunchValue(param), param.value).toBe(true)
    }
    // the host's own refusal still stands
    expect(canRememberLaunchValue(row('systemScene', 'https://ui.example.test', false))).toBe(false)
  })

  it('reads anything that is not the list as no list', () => {
    for (const stored of ['', 'nonsense', '{}', '"realm"', 'null', '[["realm"]]', '[["realm", 7]]', '[{"name":"realm","value":"https://realm.example.test"}]']) {
      setPref(PREF.launchAllowed, stored)
      resetLaunchAllowed()
      expect(isLaunchValueAllowed(REALM), stored).toBe(false)
    }
    // a well-formed pair beside malformed ones still counts
    setPref(PREF.launchAllowed, JSON.stringify([null, ['realm', 'https://realm.example.test'], ['x']]))
    resetLaunchAllowed()
    expect(isLaunchValueAllowed(REALM)).toBe(true)
  })

  it('does not list a pair twice, and drops the oldest past its limit', () => {
    allowLaunchValues([REALM])
    allowLaunchValues([REALM])
    expect(allowedLaunchValues()).toHaveLength(1)
    allowLaunchValues(Array.from({ length: 50 }, (_, i) => row('realm', `https://realm-${i}.example.test`)))
    expect(allowedLaunchValues()).toHaveLength(50)
    expect(isLaunchValueAllowed(REALM)).toBe(false)
    expect(isLaunchValueAllowed(row('realm', 'https://realm-49.example.test'))).toBe(true)
  })

  it('forgets every pair, and tells who listens', () => {
    const changed = vi.fn()
    const stop = subscribeAllowedLaunchValues(changed)
    allowLaunchValues([REALM])
    expect(changed).toHaveBeenCalledTimes(1)
    forgetLaunchValues()
    expect(changed).toHaveBeenCalledTimes(2)
    expect(isLaunchValueAllowed(REALM)).toBe(false)
    expect(getPref(PREF.launchAllowed)).toBe('[]')
    // nothing to forget: nobody is told
    forgetLaunchValues()
    expect(changed).toHaveBeenCalledTimes(2)
    stop()
  })

  it('forgets what another tab stored after this page read the list', () => {
    expect(allowedLaunchValues()).toEqual([])
    // another tab of the same browser remembers a pair
    setPref(PREF.launchAllowed, JSON.stringify([['realm', 'https://realm.example.test']]))
    forgetLaunchValues()
    expect(getPref(PREF.launchAllowed)).toBe('[]')
    resetLaunchAllowed()
    expect(isLaunchValueAllowed(REALM)).toBe(false)
  })

  it('adds to what is stored now, not to the list this page first read', () => {
    const catalyst = row('catalyst', 'https://peer.example.test')
    allowLaunchValues([REALM])
    // another tab forgets everything, then remembers a pair of its own
    setPref(PREF.launchAllowed, JSON.stringify([['catalyst', 'https://peer.example.test']]))
    allowLaunchValues([row('realm', 'https://other.example.test')])
    expect(allowedLaunchValues()).toEqual([
      ['catalyst', 'https://peer.example.test'],
      ['realm', 'https://other.example.test']
    ])
    expect(isLaunchValueAllowed(REALM)).toBe(false)
    expect(isLaunchValueAllowed(catalyst)).toBe(true)
  })
})
