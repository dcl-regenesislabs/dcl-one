// The in-world Shop's Favourites in the web shell: the shell holds the login and its key, so the list and the hearts are
// signed by the shell (its 'identity' and 'sign' requests) as the login it pinned, whatever this browser's storage now
// says, and never read or changed for a login whose root isn't the HUD's.
import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'

const shell = vi.hoisted(() => ({ request: vi.fn() }))
vi.mock('@explorer-core/lib/shell', () => ({
  inShell: true,
  postToShell: vi.fn(),
  shellRequest: (method: string, params?: unknown) => shell.request(method, params),
  onShellMessage: () => () => undefined
}))

import InWorldShop, { type InWorldShopProps } from '@dcl/one-ui/apps/shop/InWorldShop'
import { primeRemoteFlags } from '@dcl/one-ui/apps/shop/remote-flags'
import { DEFAULT_LIST_ID } from '@shop/market/lib/favorites'
import { PopupHost, resetPopups } from '@hud/design'
import type { Profile } from '@explorer-core/engine/protocol'
import { fakeProfileState } from '@hud/test/harness'

const A = '0x00000000000000000000000000000000000000aa'
const B = '0x00000000000000000000000000000000000000bb'
const EPHEMERAL_A = '0x000000000000000000000000000000000000e0a0'
const CONTRACT = '0x1111111111111111111111111111111111111111'
const ARMOR = `${CONTRACT}-1`
const ME: Profile = { address: A, name: 'Mojito', hasClaimedName: true, isGuest: false }
const SIGNATURE = '0x5151'

/** A public login, as the shell's 'identity' answers it: the chain and the ephemeral address, never the key. */
const publicLogin = (root: string, ephemeral: string) => ({
  address: root,
  identity: {
    ephemeralIdentity: { address: ephemeral, publicKey: '0x04' },
    expiration: new Date(Date.now() + 7 * 24 * 3600_000).toISOString(),
    authChain: [
      { type: 'SIGNER', payload: root, signature: '' },
      { type: 'ECDSA_EPHEMERAL', payload: `Ephemeral address: ${ephemeral}`, signature: '0x00' }
    ]
  }
})

/** Another account's sign-in sitting in storage, as another tab can leave it, key and all. */
function storeSignIn(address: string): void {
  const expiration = new Date(Date.now() + 7 * 24 * 3600_000).toISOString()
  localStorage.setItem(
    `single-sign-on-${address}`,
    JSON.stringify({
      ephemeralIdentity: { address: '0x000000000000000000000000000000000000e0b0', publicKey: '0x04', privateKey: `0x${'22'.repeat(32)}` },
      expiration,
      authChain: [
        { type: 'SIGNER', payload: address, signature: '' },
        { type: 'ECDSA_EPHEMERAL', payload: `Expiration: ${expiration}`, signature: '0x00' }
      ]
    })
  )
}

const listingRow = {
  tradeId: 'trade-1', listingType: 'primary', source: 'native', acquisition: 'store', contractAddress: CONTRACT, itemId: '1', tokenId: null,
  name: 'Golden Armor', thumbnail: 'https://example.com/armor.png', rarity: 'epic', category: 'wearable', wearableCategory: 'upper_body',
  creator: '0x2222222222222222222222222222222222222222', priceCredits: 500, manaWei: null, available: 35, network: 'MATIC', chainId: 137
}

const urlOf = (input: RequestInfo | URL): URL => new URL(String(input instanceof Request ? input.url : input), location.href)

function serve(saved: string[]): ReturnType<typeof vi.fn> {
  const f = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const path = urlOf(input).pathname
    if (path.endsWith('/v3/catalog/unified')) return Response.json({ data: [listingRow], total: 1 })
    if (path.endsWith('/v3/catalog/items')) return Response.json({ data: [] })
    if (path.endsWith(`/v1/lists/${DEFAULT_LIST_ID}/picks`)) return Response.json({ ok: true, data: { results: saved.map((itemId) => ({ itemId })), total: saved.length } })
    if (/\/v1\/picks\//.test(path) && init?.method === 'POST') return Response.json({ ok: true, data: { pickedByUser: true } })
    return new Response('', { status: 404 })
  })
  vi.stubGlobal('fetch', f)
  return f
}

const requestsTo = (f: ReturnType<typeof vi.fn>, pattern: RegExp, method = 'GET'): RequestInit[] =>
  f.mock.calls.filter(([input, init]) => pattern.test(urlOf(input as RequestInfo).pathname) && ((init as RequestInit | undefined)?.method ?? 'GET') === method).map(([, init]) => init as RequestInit)

/** The root (SIGNER) a signed request's chain starts with, and whether it carries the shell's signature. */
function chainOf(init: RequestInit): { root: string | undefined; signature: string | undefined } {
  const headers = (init.headers ?? {}) as Record<string, string>
  const links = Object.keys(headers).filter((h) => h.startsWith('x-identity-auth-chain-')).sort().map((h) => JSON.parse(headers[h]!) as { type: string; payload: string; signature: string })
  return { root: links.find((l) => l.type === 'SIGNER')?.payload, signature: links.find((l) => l.type === 'ECDSA_SIGNED_ENTITY')?.signature }
}

function renderShop(over: Partial<InWorldShopProps> = {}) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const props: InWorldShopProps = {
    shop: { open: true, toggle: vi.fn() }, profile: fakeProfileState({ data: ME }), onNavigate: vi.fn(), setEngineViewport: vi.fn(), equipped: [],
    preview: vi.fn(), focus: vi.fn(), stage: vi.fn(), nametag: vi.fn(), emote: vi.fn(), rotate: vi.fn(), zoom: vi.fn(), ...over
  }
  render(
    <QueryClientProvider client={client}>
      <InWorldShop {...props} />
      <PopupHost />
    </QueryClientProvider>
  )
}

const scrollTo = HTMLElement.prototype.scrollTo
beforeEach(() => {
  HTMLElement.prototype.scrollTo = function (): void {}
})
afterEach(() => {
  HTMLElement.prototype.scrollTo = scrollTo
  localStorage.clear()
  shell.request.mockReset()
  primeRemoteFlags(null)
  resetPopups()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

/** The shell, holding `login`: it answers 'identity' with it, signs with its ephemeral key, and fails anything else. */
function shellHolding(login: ReturnType<typeof publicLogin>): void {
  shell.request.mockImplementation(async (method: string, params?: { signer?: string }) => {
    if (method === 'identity') return login
    if (method === 'sign') {
      if (params?.signer?.toLowerCase() !== login.identity.ephemeralIdentity.address.toLowerCase()) throw new Error('not signed in')
      return SIGNATURE
    }
    throw new Error(`no ${method} here`)
  })
}

describe('in-world shop favourites in the web shell', () => {
  it('reads and saves as the login the shell pinned, signed by the shell, with another account in storage', async () => {
    storeSignIn(B)
    shellHolding(publicLogin(A, EPHEMERAL_A))
    const f = serve([])
    renderShop()
    await userEvent.click(screen.getByRole('tab', { name: 'Wearables' }))
    await userEvent.click(await screen.findByRole('button', { name: 'Golden Armor' }, { timeout: 5000 }))
    const panel = screen.getByRole('complementary', { name: 'Golden Armor' })
    const heart = (): HTMLElement => within(panel).getByRole('button', { name: /favourites$/ })
    await waitFor(() => expect(heart()).toBeEnabled())
    const reads = requestsTo(f, /\/v1\/lists\/.+\/picks$/)
    expect(reads.length).toBeGreaterThan(0)
    for (const init of reads) expect(chainOf(init)).toEqual({ root: A, signature: SIGNATURE })
    await userEvent.click(heart())
    await waitFor(() => expect(requestsTo(f, /\/v1\/picks\//, 'POST')).toHaveLength(1))
    expect(chainOf(requestsTo(f, /\/v1\/picks\//, 'POST')[0]!)).toEqual({ root: A, signature: SIGNATURE })
    // The save taken, the list is read again, signed as A too.
    await waitFor(() => expect(requestsTo(f, /\/v1\/lists\/.+\/picks$/).length).toBe(reads.length + 1))
    const allReads = requestsTo(f, /\/v1\/lists\/.+\/picks$/)
    for (const init of allReads) expect(chainOf(init)).toEqual({ root: A, signature: SIGNATURE })
    // Every signature was the shell's, by A's ephemeral key: B's key in storage was never used.
    const signs = shell.request.mock.calls.filter(([method]) => method === 'sign')
    expect(signs.length).toBe(allReads.length + 1)
    expect(signs.every(([, params]) => (params as { signer: string }).signer === EPHEMERAL_A)).toBe(true)
  })

  it('sends nothing when the shell holds a login whose root is not the HUD\'s', async () => {
    shellHolding(publicLogin(B, '0x000000000000000000000000000000000000e0b0'))
    const f = serve([ARMOR])
    renderShop()
    await userEvent.click(screen.getByRole('tab', { name: 'Favourites' }))
    expect(await screen.findByText("Couldn't load your favourites", {}, { timeout: 5000 })).toBeInTheDocument()
    expect(requestsTo(f, /\/v1\/lists\//)).toEqual([])
    expect(shell.request.mock.calls.some(([method]) => method === 'sign')).toBe(false)
  })
})
