// DOMAIN: the entry url's accepted-parameter set (lib/entryParams.ts) and the dialog that names
// what a link carried that nothing reads (features/gate/EntryParamsDialog.tsx).

import { MOCK_SWITCHES } from '@explorer-core/engine/mockBridge'
import { describe, expect, it } from 'vitest'
import { WEB_PARAMS } from '@explorer-core/engine/generated'
import { AUTOPILOT_PARAMS } from '@explorer-core/lib/webParams'
import { acceptedEntryParams, entryRealm, unrecognisedEntryParams } from '../lib/entryParams'

describe('acceptedEntryParams', () => {
  it('is every link-settable engine param plus the page switches, with a doc each', () => {
    const accepted = acceptedEntryParams()
    const names = accepted.map((p) => p.name)
    // /play carries no benchmark run, so the autopilot's params are not something a link can set here
    for (const p of WEB_PARAMS) expect(names.includes(p.name)).toBe(p.delivery !== 'host' && !AUTOPILOT_PARAMS.includes(p.name))
    for (const p of accepted) expect(p.doc.length).toBeGreaterThan(0)
    expect(new Set(names).size).toBe(names.length)
    expect(names).toContain('guest')
    expect(names).toContain('fps')
    expect(names).toContain('pulseCertificateHash')
    expect(names).toContain('sceneJs')
    // host-forced and debug switches are known, not advertised
    for (const internal of ['native', 'hud', 'mock', 'gate', 'simerror', 'sceneLoop']) expect(names).not.toContain(internal)
  })
})

describe('unrecognisedEntryParams', () => {
  it('is empty for a link made of accepted params only', () => {
    expect(unrecognisedEntryParams(new URLSearchParams('?realm=x&position=1,2&mock=1&preview&world=boedo'))).toEqual([])
    expect(unrecognisedEntryParams(new URLSearchParams('?native=1&hud=0&gate=gpu&gpuGuide=1&simerror=realm&debugPanel=1'))).toEqual([])
    // the engine's boot.js reads the scene loop mode from this page's url
    expect(unrecognisedEntryParams(new URLSearchParams('?sceneLoop=both&realm=x'))).toEqual([])
    // the shell's guest wallet choice (features/auth/guest.ts) is the page's own
    expect(unrecognisedEntryParams(new URLSearchParams('?guestWallet=thirdweb'))).toEqual([])
    // campaign links: Segment reads them, never called out
    expect(unrecognisedEntryParams(new URLSearchParams('?utm_source=x&utm_campaign=y&anon_user_id=abc&analyticsSession=s'))).toEqual([])
    // ad clicks: a Google Ads final url as the ad serves it, and other platforms' click ids
    expect(unrecognisedEntryParams(new URLSearchParams('?gad_source=1&gad_campaignid=2231&gbraid=0AAAAA_KoQHo8&gclid=Cj0K'))).toEqual([])
    expect(unrecognisedEntryParams(new URLSearchParams('?fbclid=a&msclkid=b&ttclid=c&twclid=d&li_fat_id=e&rdt_cid=f'))).toEqual([])
  })

  it('tells a link that carries the benchmark switches they were ignored: /play never runs the benchmark', () => {
    expect(unrecognisedEntryParams(new URLSearchParams('?autopilot&realm=supportteam.dcl.eth'))).toEqual(['autopilot'])
    expect(unrecognisedEntryParams(new URLSearchParams('?autopilot=&perfStream=/__perf/b&perfCsv'))).toEqual(['autopilot', 'perfStream', 'perfCsv'])
  })

  it('calls out `bundled`: the page always runs the scenes Sites serves, with no switch', () => {
    expect(unrecognisedEntryParams(new URLSearchParams('?bundled=1&realm=x'))).toEqual(['bundled'])
  })

  it('names each unknown key once, including the host-only editor flag', () => {
    const q = new URLSearchParams('?realm=x&reaml=y&editor&reaml=z&initialRealm=w')
    expect(unrecognisedEntryParams(q)).toEqual(['reaml', 'editor', 'initialRealm'])
  })
})

describe('entryRealm', () => {
  it('reads a world name as its .dcl.eth realm, with realm taking precedence', () => {
    expect(entryRealm(new URLSearchParams('?world=boedo'))).toBe('boedo.dcl.eth')
    expect(entryRealm(new URLSearchParams('?world=Boedo.dcl.eth'))).toBe('boedo.dcl.eth')
    expect(entryRealm(new URLSearchParams('?world=boedo&realm=https://r'))).toBe('https://r')
    expect(entryRealm(new URLSearchParams('?world=https://evil.example'))).toBeNull()
    expect(entryRealm(new URLSearchParams('?position=1,2'))).toBeNull()
  })

  it('accepts every switch the mock bridge reads, the same list in both hosts, and no longer the retired mocksettings', () => {
    const link = new URLSearchParams(MOCK_SWITCHES.map((name) => `${name}=1`).join('&'))
    expect(unrecognisedEntryParams(link)).toEqual([])
    expect([...MOCK_SWITCHES]).toEqual(expect.arrayContaining(['previousLogin', 'welcome', 'mockhold', 'mockworld', 'mockaccount', 'mockplayers', 'mockcall', 'mockstream', 'mockportables', 'mockreel', 'mockphotos']))
    expect(unrecognisedEntryParams(new URLSearchParams('?mocksettings=long'))).toEqual(['mocksettings'])
  })
})
