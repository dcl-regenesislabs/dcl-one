// DOMAIN: the launch gate's start-up realm on /play (lib/launchGate.ts untrustedLaunchRealm, over
// @explorer-core/lib/trustedRealm). The rule's own cases are the shared table
// (library/explorer-core/test/trustedRealm.test.ts); these pin what this host feeds it, behind the
// dcl-one gateway and upstream: the engine writes the realm it entered back into the address bar,
// so a reload carries the deployment's own realm and must not stop on it.

import { afterEach, describe, expect, it, vi } from 'vitest'

const load = async (onSites: boolean, search: string) => {
  vi.resetModules()
  if (onSites) window.__DCL_PUBLIC__ = {}
  else delete (window as { __DCL_PUBLIC__?: unknown }).__DCL_PUBLIC__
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
  delete (window as { __DCL_PUBLIC__?: unknown }).__DCL_PUBLIC__
  window.history.replaceState(null, '', '/')
})

describe("the launch gate's start-up realm", () => {
  it.each([true, false])("passes the deployment's own realms without a lookup (behind the gateway: %s)", async (onSites) => {
    const fetchMock = listing()
    const probe = await load(onSites, '/')
    const own = [probe.DEFAULT_REALM, `${probe.serviceUrl('worldsServer')}/world/boedo.dcl.eth`, probe.serviceUrl('catalyst'), 'boedo.dcl.eth']
    for (const url of own) expect((await load(onSites, realm(url))).untrustedLaunchRealm({ native: false }), url).toBe(null)
    expect((await load(onSites, '/?world=boedo')).untrustedLaunchRealm({ native: false })).toBe(null)
    expect((await load(onSites, '/')).untrustedLaunchRealm({ native: false })).toBe(null)
    expect(fetchMock).not.toHaveBeenCalled()
  })

  it.each([true, false])('asks the catalyst server list about any other realm (behind the gateway: %s)', async (onSites) => {
    const fetchMock = listing('https://peer.example.test')
    const m = await load(onSites, realm('https://realm.example.test'))
    const pending = m.untrustedLaunchRealm({ native: false })
    expect(pending?.param).toMatchObject({ name: 'realm', value: 'https://realm.example.test' })
    expect(fetchMock.mock.calls.map((call) => call[0])).toEqual([`${m.serviceUrl('catalyst')}/lambdas/contracts/servers`])
    await expect(pending?.trusted).resolves.toBe(false)

    const listed = (await load(onSites, realm('https://peer.example.test'))).untrustedLaunchRealm({ native: false })
    await expect(listed?.trusted).resolves.toBe(true)
  })

  it.each([true, false])('reads the server list only from a catalyst the link did not choose (behind the gateway: %s)', async (onSites) => {
    // a list that would vouch for the realm, were it asked
    const fetchMock = listing('https://realm.example.test')
    const moved = ['&baseDomain=evil.example', `&catalyst=${encodeURIComponent('https://peer.evil.example')}`, `&gateway=${encodeURIComponent('https://gateway.evil.example')}`]
    for (const more of moved) {
      const m = await load(onSites, realm('https://realm.example.test', more))
      // the gate asks about what moved the catalyst, so nothing is fetched from it before the answer
      expect(m.untrustedLaunchParams({ native: false }).length, more).toBe(1)
      const pending = m.untrustedLaunchRealm({ native: false })
      expect(pending?.param.name, more).toBe('realm')
      await expect(pending?.trusted, more).resolves.toBe(false)
    }
    expect(fetchMock).not.toHaveBeenCalled()
  })

  it('lets the gate remember a row with a value of its own, and no other', async () => {
    listing()
    const rows = async (search: string) => {
      const m = await load(true, search)
      const realmRow = m.untrustedLaunchRealm({ native: false })?.param
      return Object.fromEntries([...m.untrustedLaunchParams({ native: false }), ...(realmRow != null ? [realmRow] : [])].map((p) => [p.name, p.canRemember]))
    }
    const catalyst = encodeURIComponent('https://peer.evil.example')
    expect(await rows(realm('https://realm.example.test', `&catalyst=${catalyst}`))).toEqual({ catalyst: true, realm: true })
    // a gateway the Explorer will use, against one it refused and ignores
    expect(await rows(`/?gateway=${encodeURIComponent('https://gateway.evil.example')}`)).toEqual({ gateway: true })
    expect(await rows('/?gateway=nonsense')).toEqual({ gateway: false })
    // no value of its own: remembering it would cover the whole param
    expect(await rows('/?sceneJs')).toEqual({ sceneJs: false })
    // the interface scene takes the session over, so it is asked about at every launch
    expect(await rows(`/?systemScene=${encodeURIComponent('https://ui.example.test/scene')}`)).toEqual({ systemScene: false })
  })

  it('gates the realm when the server list cannot be read', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('down', { status: 502 })))
    const pending = (await load(true, realm('https://realm.example.test'))).untrustedLaunchRealm({ native: false })
    await expect(pending?.trusted).resolves.toBe(false)
  })

  it('is not switched off by anything else a link can carry', async () => {
    listing()
    for (const more of ['&preview=true', '&editor', '&realmHeld=0', '&guest=1']) {
      const pending = (await load(true, realm('https://realm.example.test', more))).untrustedLaunchRealm({ native: false })
      expect(pending?.param.name, more).toBe('realm')
    }
  })
})
