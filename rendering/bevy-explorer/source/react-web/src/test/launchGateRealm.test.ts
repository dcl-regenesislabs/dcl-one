// DOMAIN: the launch gate's start-up realm (lib/launchGate.ts untrustedLaunchRealm, over
// @explorer-core/lib/trustedRealm). The rule's own cases are the shared table
// (library/explorer-core/test/trustedRealm.test.ts); these pin what this host feeds it: the entry
// url's realm, the session's base domain and services, and the server list's address.

import { afterEach, describe, expect, it, vi } from 'vitest'

const load = async (search: string) => {
  vi.resetModules()
  window.history.replaceState(null, '', search)
  const base = await import('../lib/baseDomain')
  const gate = await import('../lib/launchGate')
  return { ...base, ...gate }
}
const realm = (url: string, more = ''): string => `/?realm=${encodeURIComponent(url)}${more}`
const listing = (...baseUrls: string[]) => {
  const fetchMock = vi.fn(async (_url: string) => new Response(JSON.stringify(baseUrls.map((baseUrl) => ({ baseUrl })))))
  vi.stubGlobal('fetch', fetchMock)
  return fetchMock
}

afterEach(() => {
  vi.unstubAllGlobals()
  window.history.replaceState(null, '', '/')
})

describe("the launch gate's start-up realm", () => {
  it('asks nothing without a realm', async () => {
    const fetchMock = listing()
    expect((await load('/')).untrustedLaunchRealm({ native: false })).toBe(null)
    expect((await load('/?position=10,20')).untrustedLaunchRealm({ native: false })).toBe(null)
    expect(fetchMock).not.toHaveBeenCalled()
  })

  it("passes the deployment's own realms without a lookup, as the engine writes them back into the address bar", async () => {
    const fetchMock = listing()
    const probe = await load('/')
    const own = [probe.DEFAULT_REALM, `${probe.serviceUrl('worldsServer')}/world/boedo.dcl.eth`, probe.serviceUrl('catalyst'), 'boedo.dcl.eth', 'http://127.0.0.1:8000']
    for (const url of own) expect((await load(realm(url))).untrustedLaunchRealm({ native: false }), url).toBe(null)
    expect((await load('/?world=boedo')).untrustedLaunchRealm({ native: false })).toBe(null)
    expect(fetchMock).not.toHaveBeenCalled()
  })

  it("passes a realm under the session's own base domain", async () => {
    const fetchMock = listing()
    const m = await load(realm('https://realms.one.example/main', '&baseDomain=one.example'))
    expect(m.untrustedLaunchRealm({ native: false })).toBe(null)
    // the domain itself is the gate's `baseDomain` row
    expect(m.untrustedLaunchParams({ native: false }).map((p) => p.name)).toEqual(['baseDomain'])
    expect(fetchMock).not.toHaveBeenCalled()
  })

  it('asks the catalyst server list about any other realm, and gates the realm it does not name', async () => {
    const fetchMock = listing('https://peer.example.test')
    const m = await load(realm('https://realm.example.test'))
    const pending = m.untrustedLaunchRealm({ native: false })
    expect(pending?.param).toMatchObject({ name: 'realm', value: 'https://realm.example.test' })
    expect(pending?.param.warning).toMatch(/Decentraland does not run/)
    expect(fetchMock.mock.calls.map((call) => call[0])).toEqual([`${m.serviceUrl('catalyst')}/lambdas/contracts/servers`])
    await expect(pending?.trusted).resolves.toBe(false)

    const listed = (await load(realm('https://peer.example.test/'))).untrustedLaunchRealm({ native: false })
    expect(listed?.param.value).toBe('https://peer.example.test/')
    await expect(listed?.trusted).resolves.toBe(true)
  })

  it('reads the server list only from a catalyst the link did not choose', async () => {
    // a list that would vouch for the realm, were it asked
    const fetchMock = listing('https://realm.example.test')
    const moved = ['&baseDomain=evil.example', `&catalyst=${encodeURIComponent('https://peer.evil.example')}`, `&gateway=${encodeURIComponent('https://gateway.evil.example')}`]
    for (const more of moved) {
      const m = await load(realm('https://realm.example.test', more))
      // the gate asks about what moved the catalyst, so nothing is fetched from it before the answer
      expect(m.untrustedLaunchParams({ native: false }).length, more).toBe(1)
      const pending = m.untrustedLaunchRealm({ native: false })
      expect(pending?.param.name, more).toBe('realm')
      await expect(pending?.trusted, more).resolves.toBe(false)
    }
    expect(fetchMock).not.toHaveBeenCalled()

    // a catalyst override the gate does not ask about is read as the session's own
    const zone = await load(realm('https://realm.example.test', `&catalyst=${encodeURIComponent('https://peer.decentraland.zone')}`))
    expect(zone.untrustedLaunchParams({ native: false })).toEqual([])
    await expect(zone.untrustedLaunchRealm({ native: false })?.trusted).resolves.toBe(true)
    expect(fetchMock.mock.calls.map((call) => call[0])).toEqual(['https://peer.decentraland.zone/lambdas/contracts/servers'])
  })

  it('lets the gate remember a row with a value of its own, and no other', async () => {
    listing()
    const rows = async (search: string) => {
      const m = await load(search)
      const realmRow = m.untrustedLaunchRealm({ native: false })?.param
      return Object.fromEntries([...m.untrustedLaunchParams({ native: false }), ...(realmRow != null ? [realmRow] : [])].map((p) => [p.name, p.canRemember]))
    }
    const catalyst = encodeURIComponent('https://peer.evil.example')
    expect(await rows(realm('https://realm.example.test', `&baseDomain=evil.example&catalyst=${catalyst}&contentServer=${catalyst}&pulseCertificateHash=abc`))).toEqual({
      baseDomain: true,
      catalyst: true,
      contentServer: true,
      pulseCertificateHash: true,
      realm: true
    })
    // a gateway the Explorer will use, against one it refused and ignores
    expect(await rows(`/?gateway=${encodeURIComponent('https://gateway.evil.example')}`)).toEqual({ gateway: true })
    expect(await rows('/?gateway=nonsense')).toEqual({ gateway: false })
    // no value of its own: remembering it would cover the whole param
    expect(await rows('/?sceneJs')).toEqual({ sceneJs: false })
    // the interface scene takes the session over, so it is asked about at every launch
    expect(await rows(`/?systemScene=${encodeURIComponent('https://ui.example.test/scene')}`)).toEqual({ systemScene: false })
  })

  it('gates the realm when the server list cannot be read', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => Promise.reject(new TypeError('Failed to fetch'))))
    const pending = (await load(realm('https://realm.example.test'))).untrustedLaunchRealm({ native: false })
    await expect(pending?.trusted).resolves.toBe(false)
  })

  it('is not switched off by anything else a link can carry', async () => {
    listing()
    for (const more of ['&preview=true', '&editor', '&realmHeld=0', '&guest=1', '&position=0,0']) {
      const pending = (await load(realm('https://realm.example.test', more))).untrustedLaunchRealm({ native: false })
      expect(pending?.param.name, more).toBe('realm')
    }
  })

  it('on native asks only about a realm the engine held the world over', async () => {
    const fetchMock = listing()
    // the engine booted into it: its own rule trusts it, or the launch is exempt (--preview, --editor)
    expect((await load(realm('https://realm.example.test', '&native=1'))).untrustedLaunchRealm({ native: true })).toBe(null)
    expect(fetchMock).not.toHaveBeenCalled()
    const held = (await load(realm('https://realm.example.test', '&native=1&realmHeld=1'))).untrustedLaunchRealm({ native: true })
    expect(held?.param).toMatchObject({ name: 'realm', value: 'https://realm.example.test' })
    await expect(held?.trusted).resolves.toBe(false)
  })
})
