// The start-up realm rule (lib/trustedRealm.ts). The case table is shared with the engine's
// common::trusted_realm, which runs the same rows.
import { afterEach, describe, expect, it, vi } from 'vitest'
import table from '../lib/trustedRealmCases.json'
import { fetchRealmInServerList, isStaticallyTrustedRealm, realmInServerList } from '../lib/trustedRealm'

describe('isStaticallyTrustedRealm', () => {
  it.each(table.cases)('$realm on $baseDomain: $why', ({ realm, baseDomain, customBaseDomain, services, trusted }) => {
    expect(isStaticallyTrustedRealm(realm, { baseDomain, customBaseDomain, services })).toBe(trusted)
  })
})

const SERVERS = [
  { baseUrl: 'https://peer.decentraland.org', owner: '0x1', id: '0x01' },
  { baseUrl: 'https://Interconnected.online/', owner: '0x2', id: '0x02' }
]

describe('realmInServerList', () => {
  it('finds a listed catalyst whatever its case or trailing slashes', () => {
    expect(realmInServerList('https://peer.decentraland.org', SERVERS)).toBe(true)
    expect(realmInServerList('https://PEER.decentraland.org//', SERVERS)).toBe(true)
    expect(realmInServerList(' https://interconnected.online ', SERVERS)).toBe(true)
  })

  it('matches the whole address, not a prefix of it or a path under it', () => {
    expect(realmInServerList('https://peer.decentraland.org.evil.example', SERVERS)).toBe(false)
    expect(realmInServerList('https://peer.decentraland.org/content', SERVERS)).toBe(false)
    expect(realmInServerList('http://peer.decentraland.org', SERVERS)).toBe(false)
  })

  it('lists nothing when the body is not the list', () => {
    for (const body of [null, undefined, {}, 'https://peer.decentraland.org', [null, 1, { baseUrl: 7 }, {}]]) {
      expect(realmInServerList('https://peer.decentraland.org', body), JSON.stringify(body)).toBe(false)
    }
  })
})

describe('fetchRealmInServerList', () => {
  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('reads the list from the address it is given', async () => {
    const fetchMock = vi.fn(async (_url: string) => new Response(JSON.stringify(SERVERS)))
    vi.stubGlobal('fetch', fetchMock)
    await expect(fetchRealmInServerList('https://peer.decentraland.org', 'https://peer.example/lambdas/contracts/servers')).resolves.toBe(true)
    expect(fetchMock.mock.calls[0]?.[0]).toBe('https://peer.example/lambdas/contracts/servers')
    await expect(fetchRealmInServerList('https://realm.example', 'https://peer.example/lambdas/contracts/servers')).resolves.toBe(false)
  })

  it('is not listed when the server fails, answers nonsense or cannot be reached', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('down', { status: 503 })))
    await expect(fetchRealmInServerList('https://peer.decentraland.org', 'https://peer.example/servers')).resolves.toBe(false)
    vi.stubGlobal('fetch', vi.fn(async () => new Response('<html>')))
    await expect(fetchRealmInServerList('https://peer.decentraland.org', 'https://peer.example/servers')).resolves.toBe(false)
    vi.stubGlobal('fetch', vi.fn(async () => Promise.reject(new TypeError('Failed to fetch'))))
    await expect(fetchRealmInServerList('https://peer.decentraland.org', 'https://peer.example/servers')).resolves.toBe(false)
  })

  it('stops waiting after its timeout', async () => {
    // a server that never answers: only the abort signal ends the request
    vi.stubGlobal(
      'fetch',
      vi.fn(
        (_url: string, init?: RequestInit) =>
          new Promise((_resolve, reject) => init?.signal?.addEventListener('abort', () => reject(init.signal?.reason)))
      )
    )
    await expect(fetchRealmInServerList('https://peer.decentraland.org', 'https://peer.example/servers', 20)).resolves.toBe(false)
  })
})
