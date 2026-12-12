// Which rows the launch gate asks about (features/gate/launchQuestions.ts).
import { describe, expect, it } from 'vitest'
import type { UntrustedParam } from '@explorer-core/hostContract'
import { launchQuestions } from '../features/gate/launchQuestions'

const DOMAIN: UntrustedParam = { name: 'baseDomain', value: 'one.example', warning: 'w', canRemember: true }
const SCENE_JS: UntrustedParam = { name: 'sceneJs', value: 'on', warning: 'w', canRemember: false }
const REALM: UntrustedParam = { name: 'realm', value: 'https://realm.example.test', warning: 'w', canRemember: true }
const none = (): boolean => false
const only =
  (...allowed: UntrustedParam[]) =>
  (param: UntrustedParam): boolean =>
    allowed.includes(param)

describe('launchQuestions', () => {
  it('asks nothing of a launch with nothing untrusted', () => {
    expect(launchQuestions([], null, 'trusted', none)).toEqual({ checking: false, rows: [] })
  })

  it('waits for the server list before it asks anything, so every row shows at once', () => {
    expect(launchQuestions([DOMAIN], REALM, 'checking', none)).toEqual({ checking: true, rows: [] })
    expect(launchQuestions([DOMAIN], REALM, 'untrusted', none)).toEqual({ checking: false, rows: [DOMAIN, REALM] })
    expect(launchQuestions([DOMAIN], REALM, 'trusted', none)).toEqual({ checking: false, rows: [DOMAIN] })
  })

  it('leaves out the values the player always allows, and keeps the rest', () => {
    expect(launchQuestions([DOMAIN, SCENE_JS], REALM, 'untrusted', only(DOMAIN))).toEqual({ checking: false, rows: [SCENE_JS, REALM] })
    expect(launchQuestions([DOMAIN], REALM, 'untrusted', only(DOMAIN, REALM))).toEqual({ checking: false, rows: [] })
  })

  it('does not wait for the server list about a realm the player always allows', () => {
    expect(launchQuestions([], REALM, 'checking', only(REALM))).toEqual({ checking: false, rows: [] })
    expect(launchQuestions([SCENE_JS], REALM, 'checking', only(REALM))).toEqual({ checking: false, rows: [SCENE_JS] })
  })
})
