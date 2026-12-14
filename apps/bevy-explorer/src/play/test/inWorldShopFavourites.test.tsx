// The in-world Shop's Favourites: the buyer's saved items (the web Shop's default favourites list), the heart that saves
// and removes them from the item panel, and the section that lists them (or says nothing is saved yet). Every list read
// and every heart is signed as the HUD's login, with the Explorer's own sign-in for it, or isn't sent.
import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { generatePrivateKey, privateKeyToAccount } from 'viem/accounts'
import InWorldShop, { type InWorldShopProps } from '@dcl/one-ui/apps/shop/InWorldShop'
import { primeRemoteFlags } from '@dcl/one-ui/apps/shop/remote-flags'
import { DEFAULT_LIST_ID } from '@shop/market/lib/favorites'
import { FAVORITES_KEY } from '@dcl/one-ui/apps/shop/favoritesQuery'
import * as hudDesign from '@hud/design'
import { PopupHost, resetPopups } from '@hud/design'
import type { Profile } from '@explorer-core/engine/protocol'
import { fakeProfileState } from '@hud/test/harness'

const BUYER = '0x00000000000000000000000000000000000ab47f'
const OTHER = '0x00000000000000000000000000000000000cafe0'
const ME: Profile = { address: BUYER, name: 'Mojito', hasClaimedName: true, isGuest: false }
const CONTRACT = '0x1111111111111111111111111111111111111111'
const CREATOR = '0x2222222222222222222222222222222222222222'
const ARMOR = `${CONTRACT}-1`
const SALES_ON = { 'dapps-shop-creator-sales': true }

/** The Explorer's sign-in for `address`, kept as the auth site keeps it (`single-sign-on-<address>`), for `days`. */
function signIn(address: string, days = 7): void {
  const key = generatePrivateKey()
  const ephemeral = privateKeyToAccount(key)
  const expiration = new Date(Date.now() + days * 24 * 3600_000).toISOString()
  localStorage.setItem(
    `single-sign-on-${address}`,
    JSON.stringify({
      ephemeralIdentity: { address: ephemeral.address, publicKey: ephemeral.publicKey, privateKey: key },
      expiration,
      authChain: [
        { type: 'SIGNER', payload: address, signature: '' },
        { type: 'ECDSA_EPHEMERAL', payload: `Decentraland Login\nEphemeral address: ${ephemeral.address}\nExpiration: ${expiration}`, signature: '0x00' }
      ]
    })
  )
}

// A row of the listings feed (/v3/catalog/unified), what the Wearables tab lists.
const listingRow = (over: Record<string, unknown> = {}): Record<string, unknown> => ({
  tradeId: 'trade-1',
  listingType: 'primary',
  source: 'native',
  acquisition: 'store',
  contractAddress: CONTRACT,
  itemId: '1',
  tokenId: null,
  name: 'Golden Armor',
  thumbnail: 'https://example.com/armor.png',
  rarity: 'epic',
  category: 'wearable',
  wearableCategory: 'upper_body',
  creator: CREATOR,
  priceCredits: 500,
  manaWei: null,
  available: 35,
  network: 'MATIC',
  chainId: 137,
  ...over
})

// A row of the catalogue (/v3/catalog/items), what Favourites reads its saved items from: list prices only.
const catalogueRow = (over: Record<string, unknown> = {}): Record<string, unknown> => ({
  id: ARMOR,
  name: 'Golden Armor',
  creator: CREATOR,
  contractAddress: CONTRACT,
  itemId: '1',
  category: 'wearable',
  rarity: 'epic',
  network: 'MATIC',
  chainId: 137,
  thumbnail: 'https://example.com/armor.png',
  priceCredits: 500,
  price: '5000000000000000000',
  available: 35,
  isOnSale: true,
  tradeId: 'trade-1',
  data: { wearable: { category: 'upper_body', bodyShapes: [], isSmart: false } },
  ...over
})

interface Routes {
  /** The ids saved on the default list, newest first; a pick or an unpick changes them as the server would. */
  saved?: string[]
  catalogue?: Record<string, unknown>[]
  /** The listings feed: the Wearables tab, and the creators' sales a page of favourites asks for. */
  listings?: Record<string, unknown>[]
  /** Picks and unpicks the server refuses. */
  refusePicks?: boolean
  /** Held until it resolves: each pick answers only then. */
  holdPicks?: () => Promise<void>
  flags?: Record<string, boolean>
}

const urlOf = (input: RequestInfo | URL): URL => new URL(String(input instanceof Request ? input.url : input), location.href)

/** The Shop's endpoints by path: the listings, the catalogue by id, the default list's picks and the pick route. */
function serve(routes: Routes): ReturnType<typeof vi.fn> {
  const saved = [...(routes.saved ?? [])]
  const f = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = urlOf(input)
    const path = url.pathname
    if (path.endsWith('/dapps.json') && routes.flags != null) return Response.json({ flags: routes.flags })
    if (path.endsWith('/v3/catalog/unified')) {
      const data = routes.listings ?? [listingRow()]
      return Response.json({ data, total: data.length })
    }
    if (path.endsWith('/v3/catalog/items')) {
      const ids = url.searchParams.getAll('id')
      return Response.json({ data: (routes.catalogue ?? [catalogueRow()]).filter((r) => ids.includes(String(r.id))) })
    }
    if (path.endsWith(`/v1/lists/${DEFAULT_LIST_ID}/picks`)) {
      const offset = Number(url.searchParams.get('offset') ?? 0)
      const limit = Number(url.searchParams.get('limit') ?? 100)
      return Response.json({ ok: true, data: { results: saved.slice(offset, offset + limit).map((itemId) => ({ itemId })), total: saved.length } })
    }
    const pick = path.match(/\/v1\/picks\/([^/]+)$/)
    if (pick && init?.method === 'POST') {
      await routes.holdPicks?.()
      if (routes.refusePicks) return new Response('', { status: 500 })
      const key = decodeURIComponent(pick[1]!)
      const body = JSON.parse(String(init.body)) as { pickedFor?: string[]; unpickedFrom?: string[] }
      const at = saved.indexOf(key)
      if (body.pickedFor?.includes(DEFAULT_LIST_ID) && at < 0) saved.unshift(key)
      if (body.unpickedFrom?.includes(DEFAULT_LIST_ID) && at >= 0) saved.splice(at, 1)
      return Response.json({ ok: true, data: { pickedByUser: saved.includes(key) } })
    }
    return new Response('', { status: 404 })
  })
  vi.stubGlobal('fetch', f)
  return f
}

const requestsTo = (f: ReturnType<typeof vi.fn>, pattern: RegExp, method = 'GET'): { url: URL; init?: RequestInit }[] =>
  f.mock.calls
    .map(([input, init]) => ({ url: urlOf(input as RequestInfo), init: init as RequestInit | undefined }))
    .filter(({ url, init }) => pattern.test(url.pathname) && (init?.method ?? 'GET') === method)

const picks = (f: ReturnType<typeof vi.fn>): { key: string; body: unknown }[] =>
  requestsTo(f, /\/v1\/picks\//, 'POST').map(({ url, init }) => ({ key: decodeURIComponent(url.pathname.split('/v1/picks/')[1]!), body: JSON.parse(String(init!.body)) }))

const signed = (init?: RequestInit): boolean => Object.keys((init?.headers ?? {}) as Record<string, string>).some((h) => h.toLowerCase().startsWith('x-identity-auth-chain-'))
/** The account a request is signed as: its auth chain's SIGNER. */
const signerOf = (init?: RequestInit): string | undefined => {
  const headers = (init?.headers ?? {}) as Record<string, string>
  const first = Object.entries(headers).find(([h]) => h.toLowerCase() === 'x-identity-auth-chain-0')?.[1]
  return first == null ? undefined : (JSON.parse(first) as { payload: string }).payload.toLowerCase()
}

function renderShop(over: Partial<InWorldShopProps> = {}, client = new QueryClient({ defaultOptions: { queries: { retry: false } } })) {
  const props: InWorldShopProps = {
    shop: { open: true, toggle: vi.fn() },
    profile: fakeProfileState({ data: ME }),
    onNavigate: vi.fn(),
    setEngineViewport: vi.fn(),
    equipped: [],
    preview: vi.fn(),
    focus: vi.fn(),
    stage: vi.fn(),
    nametag: vi.fn(),
    emote: vi.fn(),
    rotate: vi.fn(),
    zoom: vi.fn(),
    ...over
  }
  const view = render(
    <QueryClientProvider client={client}>
      <InWorldShop {...props} />
      <PopupHost />
    </QueryClientProvider>
  )
  return { client, unmount: view.unmount }
}

const openTab = (name: 'Wearables' | 'Favourites'): Promise<void> => userEvent.click(screen.getByRole('tab', { name }))
const heart = (panel: HTMLElement): HTMLElement => within(panel).getByRole('button', { name: /favourites$/ })
const openPanel = async (): Promise<HTMLElement> => {
  await userEvent.click(await screen.findByRole('button', { name: 'Golden Armor' }, { timeout: 5000 }))
  return screen.getByRole('complementary', { name: 'Golden Armor' })
}

// jsdom has no element scrolling, which the home's rails use.
const scrollTo = HTMLElement.prototype.scrollTo
beforeEach(() => {
  HTMLElement.prototype.scrollTo = function (): void {}
  signIn(BUYER)
})
afterEach(() => {
  HTMLElement.prototype.scrollTo = scrollTo
  localStorage.clear()
  primeRemoteFlags(null)
  resetPopups()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('in-world shop favourites', () => {
  it('says nothing is saved yet, and EXPLORE THE SHOP opens the Shop home', async () => {
    serve({ saved: [] })
    renderShop()
    await openTab('Favourites')
    expect(await screen.findByText('Nothing saved yet', {}, { timeout: 5000 })).toBeInTheDocument()
    expect(screen.getByText('Tap the heart on any item to save it here and find it later.')).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Favourites (0)' })).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'EXPLORE THE SHOP' }))
    expect(screen.getByRole('tab', { name: 'All' })).toHaveAttribute('aria-selected', 'true')
  })

  it('reads the list signed as the login with its own sign-in, and an item opened there shows its heart filled', async () => {
    const f = serve({ saved: [ARMOR] })
    renderShop()
    await openTab('Favourites')
    expect(await screen.findByRole('heading', { name: 'Favourites (1)' }, { timeout: 5000 })).toBeInTheDocument()
    const reads = requestsTo(f, /\/v1\/lists\/.+\/picks$/)
    expect(reads.length).toBeGreaterThan(0)
    expect(reads.every(({ init }) => signed(init))).toBe(true)
    const panel = await openPanel()
    await waitFor(() => expect(heart(panel)).toHaveAccessibleName('Remove from favourites'))
    expect(heart(panel)).toHaveAttribute('aria-pressed', 'true')
  })

  it('saves an item with the panel\'s heart, signed, on the default list, and Favourites lists it', async () => {
    const f = serve({ saved: [] })
    renderShop()
    await openTab('Wearables')
    const panel = await openPanel()
    // The heart waits for the saved ids, so it never turns the wrong way.
    await waitFor(() => expect(heart(panel)).toBeEnabled())
    await userEvent.click(heart(panel))
    expect(heart(panel)).toHaveAccessibleName('Remove from favourites')
    await waitFor(() => expect(picks(f)).toEqual([{ key: ARMOR, body: { pickedFor: [DEFAULT_LIST_ID] } }]))
    expect(signed(requestsTo(f, /\/v1\/picks\//, 'POST')[0]!.init)).toBe(true)
    await openTab('Favourites')
    expect(await screen.findByRole('heading', { name: 'Favourites (1)' })).toBeInTheDocument()
    expect(await screen.findByRole('button', { name: 'Golden Armor' })).toBeInTheDocument()
  })

  it('removes an item from Favourites with its heart', async () => {
    const f = serve({ saved: [ARMOR] })
    renderShop()
    await openTab('Favourites')
    const panel = await openPanel()
    await waitFor(() => expect(heart(panel)).toHaveAccessibleName('Remove from favourites'))
    await userEvent.click(heart(panel))
    await waitFor(() => expect(picks(f)).toEqual([{ key: ARMOR, body: { unpickedFrom: [DEFAULT_LIST_ID] } }]))
    expect(await screen.findByText('Nothing saved yet')).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Favourites (0)' })).toBeInTheDocument()
  })

  it('sends nothing for a login whose sign-in this browser does not hold, not even an unsigned read', async () => {
    localStorage.clear()
    // Another account's sign-in is kept; the HUD shows this one.
    signIn(OTHER)
    const f = serve({ saved: [ARMOR] })
    renderShop()
    await openTab('Favourites')
    expect(await screen.findByText("Couldn't load your favourites", {}, { timeout: 5000 })).toBeInTheDocument()
    expect(requestsTo(f, /\/v1\/lists\//)).toEqual([])
    await openTab('Wearables')
    const panel = await openPanel()
    // Without the saved ids the heart is never offered, so nothing is picked as anybody.
    expect(heart(panel)).toBeDisabled()
    expect(picks(f)).toEqual([])
  })

  it('signs as the HUD login with its own sign-in when the browser also holds another account\'s that expires later', async () => {
    signIn(OTHER, 30)
    const f = serve({ saved: [ARMOR] })
    renderShop()
    await openTab('Favourites')
    expect(await screen.findByRole('heading', { name: 'Favourites (1)' }, { timeout: 5000 })).toBeInTheDocument()
    const reads = requestsTo(f, /\/v1\/lists\/.+\/picks$/)
    expect(reads.length).toBeGreaterThan(0)
    expect(reads.map(({ init }) => signerOf(init))).toEqual(reads.map(() => BUYER))
  })

  it('reads the list again after a save the server takes, so a read that landed while it was out leaves the heart right', async () => {
    let answer = (): void => undefined
    const gate = new Promise<void>((resolve) => (answer = resolve))
    serve({ saved: [], holdPicks: () => gate })
    const { client } = renderShop()
    await openTab('Wearables')
    const panel = await openPanel()
    await waitFor(() => expect(heart(panel)).toBeEnabled())
    await userEvent.click(heart(panel))
    expect(heart(panel)).toHaveAccessibleName('Remove from favourites')
    // A read of the list lands while the save is out, before the server has taken it: the heart shows that read.
    await act(() => client.refetchQueries({ queryKey: FAVORITES_KEY }))
    await waitFor(() => expect(heart(panel)).toHaveAccessibleName('Add to favourites'))
    // The save is taken: the list is read again, and the heart shows what the server holds.
    answer()
    await waitFor(() => expect(heart(panel)).toHaveAccessibleName('Remove from favourites'))
    await waitFor(() => expect(heart(panel)).toBeEnabled())
  })

  it('reads an account\'s list again once its last press settles, whichever Shop on the client is open then', async () => {
    signIn(OTHER)
    // Each account's list, and its picks held until released: the server takes a pick only then.
    const saved: Record<string, string[]> = { [BUYER]: [], [OTHER]: [] }
    const release: Record<string, () => void> = {}
    const held: Record<string, Promise<void>> = Object.fromEntries([BUYER, OTHER].map((who) => [who, new Promise<void>((resolve) => (release[who] = resolve))]))
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = urlOf(input)
        const who = signerOf(init) ?? ''
        if (url.pathname.endsWith('/v3/catalog/unified')) return Response.json({ data: [listingRow()], total: 1 })
        if (url.pathname.endsWith('/v3/catalog/items')) return Response.json({ data: [catalogueRow()].filter((r) => url.searchParams.getAll('id').includes(String(r.id))) })
        if (url.pathname.endsWith(`/v1/lists/${DEFAULT_LIST_ID}/picks`)) return Response.json({ ok: true, data: { results: (saved[who] ?? []).map((itemId) => ({ itemId })), total: saved[who]?.length ?? 0 } })
        if (/\/v1\/picks\//.test(url.pathname) && init?.method === 'POST') {
          await held[who]
          saved[who] = [ARMOR, ...(saved[who] ?? [])]
          return Response.json({ ok: true, data: { pickedByUser: true } })
        }
        return new Response('', { status: 404 })
      })
    )
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const asOther = { profile: fakeProfileState({ data: { ...ME, address: OTHER } }) }
    // A saves; a read of A's list lands before the server takes it.
    const first = renderShop({}, client)
    await openTab('Wearables')
    let panel = await openPanel()
    await waitFor(() => expect(heart(panel)).toBeEnabled())
    await userEvent.click(heart(panel))
    await act(() => client.refetchQueries({ queryKey: FAVORITES_KEY }))
    await waitFor(() => expect(heart(panel)).toHaveAccessibleName('Add to favourites'))
    // The Shop goes; B's opens on the same client and saves too. A's save is taken while B's is out, then B's.
    first.unmount()
    const second = renderShop(asOther, client)
    await openTab('Wearables')
    panel = await openPanel()
    await waitFor(() => expect(heart(panel)).toBeEnabled())
    await userEvent.click(heart(panel))
    release[BUYER]!()
    await waitFor(() => expect(saved[BUYER]).toEqual([ARMOR]))
    release[OTHER]!()
    await waitFor(() => expect(heart(panel)).toBeEnabled())
    second.unmount()
    // Back to A within the list's freshness: its heart shows the save the server took.
    renderShop({}, client)
    await openTab('Wearables')
    panel = await openPanel()
    await waitFor(() => expect(heart(panel)).toHaveAccessibleName('Remove from favourites'))
  })

  it('takes no second press while the first is out, and turns the heart back when the server refuses it', async () => {
    // The first pick waits for `answer`; any later one answers at once.
    let answer = (): void => undefined
    let gate: Promise<void> | null = new Promise<void>((resolve) => (answer = resolve))
    serve({ saved: [], refusePicks: true, holdPicks: () => gate ?? Promise.resolve() })
    const notice = vi.spyOn(hudDesign, 'showToast')
    renderShop()
    await openTab('Wearables')
    const panel = await openPanel()
    await waitFor(() => expect(heart(panel)).toBeEnabled())
    await userEvent.click(heart(panel))
    // Saved at once, and held until the server answers: a second press can't stack a second refusal on it.
    expect(heart(panel)).toHaveAccessibleName('Remove from favourites')
    expect(heart(panel)).toBeDisabled()
    answer()
    gate = null
    await waitFor(() => expect(heart(panel)).toHaveAccessibleName('Add to favourites'))
    await waitFor(() => expect(heart(panel)).toBeEnabled())
    await userEvent.click(heart(panel))
    await waitFor(() => expect(notice).toHaveBeenCalledTimes(2))
    expect(heart(panel)).toHaveAccessibleName('Add to favourites')
    expect(notice).toHaveBeenCalledWith("Your favourites couldn't be updated. Try again in a moment.", { tone: 'error' })
    await openTab('Favourites')
    expect(await screen.findByRole('heading', { name: 'Favourites (0)' })).toBeInTheDocument()
  })

  it('puts a removal the server refuses back where it stood in the list', async () => {
    const SILVER = `${CONTRACT}-2`
    serve({
      saved: [SILVER, ARMOR],
      refusePicks: true,
      catalogue: [catalogueRow({ id: SILVER, itemId: '2', name: 'Silver Armor', tradeId: 'trade-2' }), catalogueRow()]
    })
    vi.spyOn(hudDesign, 'showToast')
    renderShop()
    await openTab('Favourites')
    const names = async (): Promise<string[]> =>
      (await screen.findAllByRole('button', { name: /Armor$/ })).filter((b) => b.closest('[data-rarity]')?.tagName === 'ARTICLE').map((b) => b.getAttribute('aria-label') ?? b.textContent ?? '')
    await waitFor(async () => expect(await names()).toEqual(['Silver Armor', 'Golden Armor']))
    const panel = await openPanel()
    await waitFor(() => expect(heart(panel)).toHaveAccessibleName('Remove from favourites'))
    await userEvent.click(heart(panel))
    await waitFor(() => expect(heart(panel)).toHaveAccessibleName('Remove from favourites'))
    await waitFor(() => expect(heart(panel)).toBeEnabled())
    expect(await names()).toEqual(['Silver Armor', 'Golden Armor'])
  })

  it('shows the saved order again after two overlapping removals are both refused', async () => {
    const SILVER = `${CONTRACT}-2`
    // Each pick waits until the test answers it, in the order they came.
    const answers: (() => void)[] = []
    serve({
      saved: [SILVER, ARMOR],
      refusePicks: true,
      holdPicks: () => new Promise<void>((resolve) => answers.push(resolve)),
      catalogue: [catalogueRow({ id: SILVER, itemId: '2', name: 'Silver Armor', tradeId: 'trade-2' }), catalogueRow()]
    })
    vi.spyOn(hudDesign, 'showToast')
    renderShop()
    await openTab('Favourites')
    const cards = async (): Promise<string[]> =>
      (await screen.findAllByRole('button', { name: /Armor$/ })).filter((b) => b.closest('[data-rarity]')?.tagName === 'ARTICLE').map((b) => b.getAttribute('aria-label') ?? b.textContent ?? '')
    await waitFor(async () => expect(await cards()).toEqual(['Silver Armor', 'Golden Armor']))
    for (const name of ['Silver Armor', 'Golden Armor']) {
      await userEvent.click(screen.getAllByRole('button', { name }).find((b) => b.closest('article') != null)!)
      const panel = screen.getByRole('complementary', { name })
      await waitFor(() => expect(heart(panel)).toHaveAccessibleName('Remove from favourites'))
      await userEvent.click(heart(panel))
    }
    await waitFor(() => expect(answers).toHaveLength(2))
    answers[0]!()
    answers[1]!()
    await waitFor(async () => expect(await cards()).toEqual(['Silver Armor', 'Golden Armor']))
    expect(screen.getByRole('heading', { name: 'Favourites (2)' })).toBeInTheDocument()
  })

  it('keeps the pager when a page holds only items the Shop no longer lists', async () => {
    const gone = Array.from({ length: 48 }, (_, i) => `${CONTRACT}-${i + 100}`)
    serve({ saved: [...gone, ARMOR] })
    renderShop()
    await openTab('Favourites')
    expect(await screen.findByText('These items are no longer in the Shop', {}, { timeout: 5000 })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Favourites (49)' })).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: /next/i }))
    expect(await screen.findByRole('button', { name: 'Golden Armor' })).toBeInTheDocument()
  })

  it('asks to sign in, reading nothing, while there is no login', async () => {
    const f = serve({ saved: [ARMOR] })
    renderShop({ profile: fakeProfileState() })
    await openTab('Favourites')
    expect(await screen.findByText('Sign in to see your favourites')).toBeInTheDocument()
    expect(screen.queryByRole('status', { name: 'Loading your favourites' })).toBeNull()
    expect(requestsTo(f, /\/v1\/lists\//)).toEqual([])
  })

  it('shows a saved item at the sale its creator runs, as the catalogue does', async () => {
    serve({ saved: [ARMOR], flags: SALES_ON, listings: [listingRow({ priceCredits: 400, compareAtCredits: 500 })] })
    renderShop()
    await openTab('Favourites')
    const card = (await screen.findByRole('button', { name: 'Golden Armor' }, { timeout: 5000 })).closest('[data-rarity]') as HTMLElement
    await waitFor(() => expect(within(card).getByText('-20%')).toBeInTheDocument())
    expect(within(card).getByText('400')).toBeInTheDocument()
  })
})
