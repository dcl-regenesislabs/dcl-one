import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import * as hudDesign from '@hud/design'
import { act, fireEvent, render, renderHook, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import InWorldShop, { type InWorldShopProps } from '@dcl/one-ui/apps/shop/InWorldShop'
import { tryOnUrn, webShopUrl } from '@dcl/one-ui/apps/shop/itemLinks'
import { useShownPrice } from '@dcl/one-ui/apps/shop/ShopItems'
import type { CatalogItem } from '@shop/discovery/lib/catalogItem'
import { primeRemoteFlags } from '@dcl/one-ui/apps/shop/remote-flags'
import { defaultFilters, pageCount, readsListings, serverSort, SHOP_PAGE_SIZE, shopQueries, statusOf, type CatalogueFilters } from '@dcl/one-ui/apps/shop/catalogueQuery'
import { PopupHost, resetPopups } from '@hud/design'
import type { Wearable } from '@explorer-core/engine/protocol'
import * as commerce from '@explorer-core/features/shop/commerceAnalytics'
import { fakeProfileState, fakeSession } from '@hud/test/harness'
import { SessionProvider } from '@hud/features/session/SessionContext'
import { dispatchCancelLayer } from '@explorer-core/lib/cancelLayers'

const CONTRACT = '0x1111111111111111111111111111111111111111'
const CREATOR = '0x2222222222222222222222222222222222222222'
const ARMOR_URN = `urn:decentraland:matic:collections-v2:${CONTRACT}:1`

// A row of the catalogue (/v3/catalog/items), the feed of every status but "on sale".
const catalogueRow = (over: Record<string, unknown> = {}): Record<string, unknown> => ({
  id: `${CONTRACT}-1`,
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
  data: { wearable: { category: 'upper_body', bodyShapes: [], isSmart: false } },
  ...over
})

// A row of the listings feed (/v3/catalog/unified): what is on sale, trending and new.
const listingRow = (over: Record<string, unknown> = {}): Record<string, unknown> => ({
  tradeId: null,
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

type Feed = Record<string, unknown>[] | 'down'
interface Routes {
  catalogue?: Feed[]
  listings?: Feed[]
  trending?: Record<string, unknown>[] | 'down'
  outfits?: unknown[]
  byIds?: Record<string, unknown>[]
  entity?: { description: string; hides: string[] }
  total?: number
  /** The feature-flags service's dapps.json; without it the file is missing (every flag off). */
  flags?: Record<string, boolean>
  /** shop-api's active campaign; none runs without it. */
  campaign?: Record<string, unknown>
  /** The catalog's suggest answer (the search box's suggestions); a 404 without it. */
  suggest?: Record<string, unknown>
}

const answer = (queue: Feed[] | undefined, total?: number): Response => {
  const next = queue == null || queue.length === 0 ? [] : queue.length > 1 ? queue.shift()! : queue[0]!
  if (next === 'down') return new Response('', { status: 503 })
  return Response.json({ data: next, total: total ?? next.length })
}

/** The Shop's endpoints by path, and the flags file; anything else (profiles) is a 404. */
function serve(routes: Routes): ReturnType<typeof vi.fn> {
  const f = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(String(input instanceof Request ? input.url : input), location.href)
    const path = url.pathname
    if (path.endsWith('/v3/catalog/items')) return url.searchParams.has('id') ? Response.json({ data: routes.byIds ?? [] }) : answer(routes.catalogue, routes.total)
    if (path.endsWith('/v3/catalog/unified')) return answer(routes.listings, routes.total)
    if (path.endsWith('/v3/catalog/trending')) return routes.trending === 'down' ? new Response('', { status: 503 }) : Response.json({ data: routes.trending ?? [] })
    if (path.endsWith('/v1/outfits')) return Response.json({ outfits: routes.outfits ?? [] })
    if (path.endsWith('/v1/campaigns/active')) return Response.json({ ok: true, data: routes.campaign ?? null })
    if (path.endsWith('/v3/catalog/suggest') && routes.suggest != null) return Response.json(routes.suggest)
    if (path.endsWith('/dapps.json') && routes.flags != null) return Response.json({ flags: routes.flags })
    if (path.endsWith('/content/entities/active') && init?.method === 'POST') {
      const e = routes.entity
      return Response.json(e == null ? [] : [{ metadata: { description: e.description, data: { hides: e.hides } } }])
    }
    return new Response('', { status: 404 })
  })
  vi.stubGlobal('fetch', f)
  return f
}

/** `serve`'s answers, with a 503 for every request `down` picks while `outage.on` holds. */
function withOutage(f: ReturnType<typeof vi.fn>, down: (url: URL) => boolean): { on: boolean } {
  const outage = { on: true }
  vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(String(input instanceof Request ? input.url : input), location.href)
    return outage.on && down(url) ? new Response('', { status: 503 }) : (f as unknown as typeof fetch)(input, init)
  }))
  return outage
}

const calls = (f: ReturnType<typeof vi.fn>, suffix: string): URL[] =>
  f.mock.calls.map(([input]) => new URL(String(input instanceof Request ? input.url : input), location.href)).filter((u) => u.pathname.endsWith(suffix))

// The look the engine reports: the body shape first, then the wearables.
const BODY = 'urn:decentraland:off-chain:base-avatars:BaseMale'
const LOOK = [
  { urn: BODY, category: 'body_shape' },
  { urn: 'urn:old-shirt', category: 'upper_body' },
  { urn: 'urn:jeans', category: 'lower_body' }
] as Wearable[]

/** The page loads its chunk, its feed and its profiles first, so the first card may take a while under load. */
const findCard = (name = 'Golden Armor'): Promise<HTMLElement> => screen.findByText(name, {}, { timeout: 5000 })
const cardOf = async (name = 'Golden Armor'): Promise<HTMLElement> => (await findCard(name)).closest('[data-rarity]') as HTMLElement

function renderShop(over: Partial<InWorldShopProps> = {}) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const props: InWorldShopProps = {
    shop: { open: true, toggle: vi.fn() },
    profile: fakeProfileState(),
    onNavigate: vi.fn(),
    setEngineViewport: vi.fn(),
    equipped: LOOK,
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
  const rerender = (next: Partial<InWorldShopProps>): void =>
    view.rerender(
      <QueryClientProvider client={client}>
        <InWorldShop {...props} {...next} />
        <PopupHost />
      </QueryClientProvider>
    )
  return { props, rerender, unmount: view.unmount, client }
}

async function openTab(name: 'Wearables' | 'Emotes' | 'All' | 'Names'): Promise<void> {
  await userEvent.click(screen.getByRole('tab', { name }))
}

// jsdom has no element scrolling, which the home's rails use.
const scrollTo = HTMLElement.prototype.scrollTo
beforeEach(() => {
  HTMLElement.prototype.scrollTo = function (): void {}
})
afterEach(() => {
  HTMLElement.prototype.scrollTo = scrollTo
  // A flags answer is handed to the web Shop's fetchers' module (flagsQuery): forget it between tests.
  primeRemoteFlags(null)
  resetPopups()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

const ART = 'a'.repeat(64)
const CAMPAIGN = {
  id: 'jollydays-2026',
  name: 'JollyDays 2026',
  label: { en: 'JollyDays', es: 'Fiestas' },
  tabName: 'JollyDays',
  theme: 'holidays',
  mainTag: 'jollydays',
  tags: ['jollydays'],
  startsAt: null,
  endsAt: null,
  enabled: true,
  active: true,
  banner: {
    images: { en: { desktop: ART } },
    alt: { en: 'JollyDays: get your backpack ready' },
    cta: { label: { en: 'Explore collection' }, target: 'event' },
    ctaSide: 'right',
    background: null
  },
  accent: null,
  collections: [{ tag: 'jollydays', network: 'matic', contractAddress: CONTRACT }],
  items: [{ network: 'matic', contractAddress: CONTRACT, itemId: '1' }],
  updatedAt: 1
}

describe('in-world shop campaign', () => {
  it('leads the home with the running campaign: its banner, then a row of its items', async () => {
    serve({ campaign: CAMPAIGN, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    renderShop()
    await openTab('All')
    const banner = await screen.findByRole('img', { name: 'JollyDays: get your backpack ready' }, { timeout: 5000 })
    expect(banner.getAttribute('src')).toContain(`/campaign-images/${ART}`)
    expect(screen.getByRole('button', { name: 'Explore collection' })).toBeInTheDocument()
    const row = await screen.findByRole('region', { name: 'JollyDays' })
    expect(await within(row).findByText('Golden Armor', {}, { timeout: 5000 })).toBeInTheDocument()
  })

  it('shows nothing of a campaign when none runs', async () => {
    const f = serve({ listings: [[listingRow()]], trending: [] })
    renderShop()
    await openTab('All')
    await waitFor(() => expect(calls(f, '/v1/campaigns/active').length).toBeGreaterThan(0))
    await act(async () => {})
    expect(screen.queryByRole('img', { name: /JollyDays/ })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Explore collection' })).toBeNull()
    expect(screen.queryByRole('region', { name: 'JollyDays' })).toBeNull()
  })

  it('opens the catalogue scoped to the campaign, keeps the scope between Wearables and Emotes, and turns it off and on with its toggle', async () => {
    const f = serve({ campaign: CAMPAIGN, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    renderShop()
    await openTab('All')
    expect(screen.queryByRole('switch', { name: 'Show only JollyDays' })).toBeNull()
    await userEvent.click(await screen.findByRole('button', { name: 'Explore collection' }, { timeout: 5000 }))
    const toggle = await screen.findByRole('switch', { name: 'Show only JollyDays' })
    expect(toggle).toBeChecked()
    // read as the scope it sets, the campaign's name still its visible label
    expect(toggle.closest('label')?.textContent).toBe('JollyDays')
    // the bar's tools, first: before Filters
    expect(toggle.compareDocumentPosition(screen.getByRole('button', { name: 'Filters' })) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect(screen.getByRole('tab', { name: 'Wearables' })).toHaveAttribute('aria-selected', 'true')
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').at(-1)?.searchParams.get('contractAddress')).toBe(CONTRACT))

    await openTab('Emotes')
    expect(await screen.findByRole('switch', { name: 'Show only JollyDays' })).toBeChecked()
    await waitFor(() => {
      const last = calls(f, '/v3/catalog/unified').at(-1)!
      expect([last.searchParams.get('category'), last.searchParams.get('contractAddress')]).toEqual(['emote', CONTRACT])
    })

    await userEvent.click(screen.getByRole('switch', { name: 'Show only JollyDays' }))
    expect(screen.getByRole('switch', { name: 'Show only JollyDays' })).not.toBeChecked()
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').at(-1)?.searchParams.has('contractAddress')).toBe(false))

    // on again: the scope's page was read already, so it comes back from the cache, with its decorations
    await userEvent.click(screen.getByRole('switch', { name: 'Show only JollyDays' }))
    expect(screen.getByRole('switch', { name: 'Show only JollyDays' })).toBeChecked()
    expect(await screen.findByTestId('holiday-lights')).toBeInTheDocument()

    // a NAME or a LAND is in no campaign
    await openTab('Names')
    expect(screen.queryByRole('switch', { name: 'Show only JollyDays' })).toBeNull()
  })

  it('offers the toggle off on Wearables while a campaign runs, and on Emotes', async () => {
    serve({ campaign: CAMPAIGN, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    renderShop()
    expect(await screen.findByRole('switch', { name: 'Show only JollyDays' }, { timeout: 5000 })).not.toBeChecked()
    await openTab('Emotes')
    expect(screen.getByRole('switch', { name: 'Show only JollyDays' })).not.toBeChecked()
  })

  it("hangs the holiday decorations only on the campaign's catalogue, with the night stage behind the avatar", async () => {
    serve({ campaign: CAMPAIGN, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    const { props } = renderShop()
    await openTab('All')
    await screen.findByRole('button', { name: 'Explore collection' }, { timeout: 5000 })
    expect(screen.queryByTestId('holiday-lights')).toBeNull()
    expect(screen.queryByTestId('snowfall-back')).toBeNull()
    expect(props.stage).toHaveBeenLastCalledWith(expect.anything(), 'catalog', undefined)

    await userEvent.click(screen.getByRole('button', { name: 'Explore collection' }))
    expect(await screen.findByTestId('holiday-lights')).toBeInTheDocument()
    expect(screen.getByTestId('snowfall-back')).toHaveAttribute('data-area', 'parent')
    expect(screen.getByTestId('snowfall-front')).toHaveAttribute('data-area', 'parent')
    expect(screen.getByRole('switch', { name: 'Show only JollyDays' }).closest('label')?.className).toMatch(/campaignToggleHolidays/)
    expect(props.stage).toHaveBeenLastCalledWith(expect.anything(), 'catalog', 'holidays')

    await openTab('Emotes')
    expect(await screen.findByTestId('holiday-lights')).toBeInTheDocument()

    await userEvent.click(screen.getByRole('switch', { name: 'Show only JollyDays' }))
    expect(screen.queryByTestId('holiday-lights')).toBeNull()
    expect(screen.queryByTestId('snowfall-front')).toBeNull()
    expect(props.stage).toHaveBeenLastCalledWith(expect.anything(), 'catalog', undefined)
  })

  it('draws the toggle of a campaign without the holiday theme in the plain colour, and hangs nothing', async () => {
    serve({ campaign: { ...CAMPAIGN, theme: null, accent: { from: '#ff3355', to: '#ffd166' } }, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    const { props } = renderShop()
    await openTab('All')
    await userEvent.click(await screen.findByRole('button', { name: 'Explore collection' }, { timeout: 5000 }))
    const toggle = await screen.findByRole('switch', { name: 'Show only JollyDays' })
    expect(toggle).toBeChecked()
    expect(toggle.closest('label')?.className).not.toMatch(/campaignToggleHolidays/)
    expect(screen.queryByTestId('holiday-lights')).toBeNull()
    expect(props.stage).toHaveBeenLastCalledWith(expect.anything(), 'catalog', undefined)
  })

  it('offers no call to action for a target that is not the campaign, nor a scope a campaign without collections lacks', async () => {
    const external = { ...CAMPAIGN, banner: { ...CAMPAIGN.banner, cta: { label: { en: 'Read more' }, target: 'https://decentraland.org/blog' } } }
    serve({ campaign: external, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    const first = renderShop()
    await openTab('All')
    await screen.findByRole('img', { name: 'JollyDays: get your backpack ready' }, { timeout: 5000 })
    expect(screen.queryByRole('button', { name: 'Read more' })).toBeNull()
    first.unmount()

    serve({ campaign: { ...CAMPAIGN, collections: [] }, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    renderShop()
    await openTab('All')
    const row = await screen.findByRole('region', { name: 'JollyDays' }, { timeout: 5000 })
    expect(await within(row).findByText('Golden Armor', {}, { timeout: 5000 })).toBeInTheDocument()
    expect(within(row).queryByRole('button', { name: 'View all' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Explore collection' })).toBeNull()
  })

  it('opens the scope with the search field cleared, so no search reads as narrowing it', async () => {
    const f = serve({ campaign: CAMPAIGN, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    renderShop()
    fireEvent.change(screen.getByPlaceholderText('Search'), { target: { value: 'armor' } })
    // A search reads every status, the catalogue's own feed.
    await waitFor(() => expect(calls(f, '/v3/catalog/items').some((u) => u.searchParams.get('search') === 'armor')).toBe(true))
    await openTab('All')
    await userEvent.click(await screen.findByRole('button', { name: 'Explore collection' }, { timeout: 5000 }))
    expect(screen.getByPlaceholderText('Search')).toHaveValue('')
    await waitFor(() => {
      const last = calls(f, '/v3/catalog/unified').at(-1)!
      expect([last.searchParams.get('contractAddress'), last.searchParams.get('search')]).toEqual([CONTRACT, null])
    })
  })

  it('keeps the empty home when a running campaign draws nothing', async () => {
    serve({ campaign: { ...CAMPAIGN, banner: null, items: [], collections: [] }, trending: [], listings: [[]], outfits: [] })
    renderShop()
    await openTab('All')
    expect(await screen.findByText('Nothing on sale right now', {}, { timeout: 5000 })).toBeInTheDocument()
  })

  it("the row's View all opens the same scope, and leaving the catalogue leaves it", async () => {
    serve({ campaign: CAMPAIGN, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    renderShop()
    await openTab('All')
    const row = await screen.findByRole('region', { name: 'JollyDays' }, { timeout: 5000 })
    await userEvent.click(within(row).getByRole('button', { name: 'View all' }))
    expect(await screen.findByRole('switch', { name: 'Show only JollyDays' })).toBeChecked()
    await openTab('All')
    await openTab('Wearables')
    expect(screen.getByRole('switch', { name: 'Show only JollyDays' })).not.toBeChecked()
  })

  const SCOPE = { name: 'Show only JollyDays' }
  /** The scope is on: its toggle stands checked. */
  const scoped = (): boolean => (screen.queryByRole('switch', SCOPE) as HTMLInputElement | null)?.checked === true
  const openScope = async (): Promise<void> => {
    await openTab('All')
    await userEvent.click(await screen.findByRole('button', { name: 'Explore collection' }, { timeout: 5000 }))
    expect(await screen.findByRole('switch', SCOPE)).toBeChecked()
  }
  const lastListing = (f: ReturnType<typeof vi.fn>): URL => calls(f, '/v3/catalog/unified').at(-1)!

  it('opens a campaign whose row is all emotes on Emotes', async () => {
    const moonwalk = { category: 'emote', name: 'Moonwalk' }
    const f = serve({
      campaign: CAMPAIGN,
      byIds: [catalogueRow({ ...moonwalk, data: { emote: { category: 'dance', loop: false } } })],
      listings: [[listingRow({ ...moonwalk, wearableCategory: null })]],
      trending: []
    })
    renderShop()
    await openTab('All')
    const row = await screen.findByRole('region', { name: 'JollyDays' }, { timeout: 5000 })
    await within(row).findAllByText('Moonwalk', {}, { timeout: 5000 })
    await userEvent.click(screen.getByRole('button', { name: 'Explore collection' }))
    expect(await screen.findByRole('switch', SCOPE)).toBeChecked()
    expect(screen.getByRole('tab', { name: 'Emotes' })).toHaveAttribute('aria-selected', 'true')
    await waitFor(() => expect([lastListing(f).searchParams.get('category'), lastListing(f).searchParams.get('contractAddress')]).toEqual(['emote', CONTRACT]))
  })

  it('searches inside the scope among what is on sale, with no status to pick', async () => {
    const f = serve({ campaign: CAMPAIGN, byIds: [catalogueRow()], listings: [[listingRow()]], catalogue: [[catalogueRow()]], trending: [] })
    renderShop()
    await openScope()
    fireEvent.change(screen.getByPlaceholderText('Search'), { target: { value: 'armor' } })
    await waitFor(() => expect([lastListing(f).searchParams.get('search'), lastListing(f).searchParams.get('contractAddress')]).toEqual(['armor', CONTRACT]))
    // Outside a scope a search reads every status, the catalogue's own feed: inside, never.
    expect(calls(f, '/v3/catalog/items').filter((u) => u.searchParams.has('search'))).toEqual([])
    await userEvent.click(screen.getByRole('button', { name: 'Filters' }))
    expect(screen.getByRole('dialog', { name: 'Filters' })).toBeInTheDocument()
    expect(screen.queryByRole('radiogroup', { name: 'Status' })).toBeNull()
  })

  it("keeps the scope's toggle out of the categories", async () => {
    serve({ campaign: CAMPAIGN, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    renderShop()
    await openScope()
    const categories = screen.getByRole('group', { name: 'Categories' })
    expect(within(categories).queryByRole('switch', SCOPE)).toBeNull()
    expect(within(categories).queryByText('JollyDays')).toBeNull()
    expect(within(categories).getByRole('button', { name: 'All' })).toBeInTheDocument()
  })

  it('leaves the scope when a scene opens the Shop', async () => {
    const f = serve({ campaign: CAMPAIGN, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    const { props, rerender } = renderShop()
    await openScope()
    rerender({ shop: { ...props.shop, request: { kind: 'shopRequest', id: 1, section: 'overview' } } })
    // A search typed on the All home leads into the catalogue with the filters it holds: none of the scope's.
    fireEvent.change(screen.getByPlaceholderText('Search'), { target: { value: 'armor' } })
    await waitFor(() => expect(calls(f, '/v3/catalog/items').some((u) => u.searchParams.get('search') === 'armor')).toBe(true))
    expect(calls(f, '/v3/catalog/items').filter((u) => u.searchParams.has('contractAddress'))).toEqual([])
    expect(scoped()).toBe(false)
  })

  it("leaves the scope on an empty scope's EXPLORE WEARABLES", async () => {
    const f = serve({ campaign: CAMPAIGN, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    // Nothing of the campaign's collections is on sale: its row holds its single item, and the scope lists nothing.
    vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(String(input instanceof Request ? input.url : input), location.href)
      return url.pathname.endsWith('/v3/catalog/unified') && url.searchParams.has('contractAddress') ? Response.json({ data: [], total: 0 }) : (f as unknown as typeof fetch)(input, init)
    }))
    renderShop()
    await openScope()
    await userEvent.click(await screen.findByRole('button', { name: 'EXPLORE WEARABLES' }, { timeout: 5000 }))
    expect(scoped()).toBe(false)
    expect(await findCard()).toBeInTheDocument()
  })

  it("offers Retry on the campaign's row when it fails, and reads it again", async () => {
    const f = serve({ campaign: CAMPAIGN, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    // Both of the row's reads fail: its single items and its collections' sales.
    const outage = withOutage(f, (u) => (u.pathname.endsWith('/v3/catalog/items') && u.searchParams.has('id')) || (u.pathname.endsWith('/v3/catalog/unified') && u.searchParams.has('contractAddress')))
    renderShop()
    await openTab('All')
    const row = await screen.findByRole('region', { name: 'JollyDays' }, { timeout: 5000 })
    expect(await within(row).findByRole('alert', {}, { timeout: 5000 })).toHaveTextContent('Couldn’t load these items.')
    outage.on = false
    await userEvent.click(within(row).getByRole('button', { name: 'Retry' }))
    expect(await within(row).findByText('Golden Armor', {}, { timeout: 5000 })).toBeInTheDocument()
  })

  it('leaves a scope whose campaign has ended or changed its collections once the Shop reads it again', async () => {
    serve({ campaign: CAMPAIGN, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    const { client } = renderShop()
    await openScope()
    const other = '0x3333333333333333333333333333333333333333'
    serve({ campaign: { ...CAMPAIGN, collections: [{ tag: 'jollydays', network: 'matic', contractAddress: other }], updatedAt: 2 }, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    await act(() => client.invalidateQueries({ queryKey: ['shop', 'campaign', 'active'] }))
    await waitFor(() => expect(scoped()).toBe(false))

    await openScope()
    serve({ byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    await act(() => client.invalidateQueries({ queryKey: ['shop', 'campaign', 'active'] }))
    await waitFor(() => expect(scoped()).toBe(false))
    expect(await findCard()).toBeInTheDocument()
  })

  it('reports the campaign with the filters and searches made inside its scope, and leaving it as a filter', async () => {
    const track = vi.spyOn(commerce, 'trackShop')
    serve({ campaign: CAMPAIGN, byIds: [catalogueRow()], listings: [[listingRow()]], trending: [] })
    renderShop()
    await openScope()
    // Top-level on both events, as Shop Searched carries it.
    const applied = (): Record<string, unknown>[] =>
      track.mock.calls.filter(([name]) => name === 'Shop Applied Filter').map(([, props]) => props as Record<string, unknown>)
    await waitFor(() => expect(applied().at(-1)).toEqual(expect.objectContaining({ campaign: 'jollydays-2026', filters: expect.objectContaining({ status: 'on_sale' }) })))
    expect(applied().at(-1)?.filters).not.toHaveProperty('campaign')

    fireEvent.change(screen.getByPlaceholderText('Search'), { target: { value: 'armor' } })
    await waitFor(() => expect(track).toHaveBeenCalledWith('Shop Searched', expect.objectContaining({ campaign: 'jollydays-2026' })))
    fireEvent.change(screen.getByPlaceholderText('Search'), { target: { value: '' } })
    await waitFor(() => expect(screen.queryByText(/Results for/)).toBeNull())

    const before = applied().length
    await userEvent.click(screen.getByRole('switch', SCOPE))
    await waitFor(() => expect(applied().length).toBeGreaterThan(before))
    expect(applied().at(-1)).not.toHaveProperty('campaign')
  })
})

describe('in-world shop catalogue query', () => {
  const base = defaultFilters('wearable')

  it('keys every input that changes a page: the filters, the page and the creator-sales flag', () => {
    const key = (f: CatalogueFilters, page = 0, creatorSales = false): string => JSON.stringify(shopQueries.catalogue(f, page, { creatorSales }).queryKey)
    const keys = [key(base), key({ ...base, category: 'Feet' }), key({ ...base, sort: 'cheapest' }), key({ ...base, search: 'armor' }), key({ ...base, rarities: ['epic'] }), key({ ...base, status: 'all' }), key({ ...base, contracts: [CONTRACT] }), key(base, 1), key(base, 0, true)]
    expect(new Set(keys).size).toBe(keys.length)
  })

  it('defaults the status as the web Shop does, on sale or everything while searching, until one is picked', () => {
    expect(statusOf(base)).toBe('on_sale')
    expect(statusOf({ ...base, search: 'armor' })).toBe('all')
    expect(statusOf({ ...base, search: 'armor', status: 'on_sale' })).toBe('on_sale')
    expect(statusOf({ ...base, status: 'not_for_sale' })).toBe('not_for_sale')
    // The default and the same status picked are one page.
    const key = (f: CatalogueFilters): string => JSON.stringify(shopQueries.catalogue(f, 0, { creatorSales: false }).queryKey)
    expect(key(base)).toBe(key({ ...base, status: 'on_sale' }))
  })

  it("reads what is on sale inside a campaign's scope, a search or a picked status included, as the web's event page", () => {
    const scoped = { ...base, contracts: [CONTRACT] }
    expect(statusOf({ ...scoped, search: 'armor' })).toBe('on_sale')
    expect(statusOf({ ...scoped, status: 'not_for_sale' })).toBe('on_sale')
    expect(readsListings({ ...scoped, search: 'armor' }, false)).toBe(true)
  })

  it('reads the listings feed for what is on sale (the default) and deals, the catalogue otherwise', () => {
    expect(readsListings(base, false)).toBe(true)
    expect(readsListings({ ...base, status: 'on_sale', search: 'armor' }, false)).toBe(true)
    expect(readsListings({ ...base, status: 'all', deals: true }, true)).toBe(true)
    expect(readsListings({ ...base, status: 'all', deals: true }, false)).toBe(false)
    expect(readsListings({ ...base, status: 'all' }, true)).toBe(false)
    expect(readsListings({ ...base, search: 'armor' }, true)).toBe(false)
  })

  it('orders a search by relevance unless another sort was picked, and counts pages', () => {
    expect(serverSort({ search: 'armor', sort: 'newest' })).toBe('relevance')
    expect(serverSort({ search: 'armor', sort: 'cheapest' })).toBe('cheapest')
    expect(pageCount(0)).toBe(1)
    expect(pageCount(SHOP_PAGE_SIZE)).toBe(1)
    expect(pageCount(SHOP_PAGE_SIZE + 1)).toBe(2)
  })

  it('tries on an item by its own URN, else its Polygon collection URN', () => {
    const item = { contractAddress: CONTRACT, itemId: '1', chainId: 137, category: 'wearable' } as Parameters<typeof tryOnUrn>[0]
    expect(tryOnUrn(item)).toBe(ARMOR_URN)
    expect(tryOnUrn({ ...item, chainId: 1 })).toBeNull()
    expect(tryOnUrn({ ...item, chainId: 1, urn: 'urn:own' })).toBe('urn:own')
    expect(webShopUrl(item)).toContain(`/shop/item/${CONTRACT}/1`)
    // Each segment is encoded, and an item without an id has no page to offer.
    expect(webShopUrl({ ...item, itemId: 'a/b' })).toContain(`/shop/item/${CONTRACT}/a%2Fb`)
    expect(webShopUrl({ ...item, itemId: null } as unknown as typeof item)).toBeNull()
  })
})

describe('in-world shop', () => {
  it('opens on the wearables on sale, as the design and the web Shop do', async () => {
    const f = serve({ listings: [[listingRow()]] })
    renderShop()
    expect(screen.getByRole('tab', { name: 'Wearables' })).toHaveAttribute('aria-selected', 'true')
    expect(await findCard('Golden Armor')).toBeInTheDocument()
    const q = calls(f, '/v3/catalog/unified').at(-1)!.searchParams
    expect(q.get('category')).toBe('wearable')
    expect(q.get('onSale')).toBe('true')
    expect(calls(f, '/v3/catalog/items')).toHaveLength(0)
    await userEvent.click(screen.getByRole('button', { name: 'Filters' }))
    expect(screen.getByRole('radio', { name: 'On sale' })).toHaveAttribute('aria-checked', 'true')
  })

  it('lists creators\u2019 primary sales only while the Marketplace is off, and resales too once it is on', async () => {
    const off = serve({ trending: [listingRow()], listings: [[listingRow()]] })
    const view = renderShop()
    expect(await findCard('Golden Armor')).toBeInTheDocument()
    await openTab('All')
    await waitFor(() => expect(calls(off, '/v3/catalog/trending').length).toBeGreaterThan(0))
    for (const suffix of ['/v3/catalog/unified', '/v3/catalog/trending']) {
      expect(calls(off, suffix).every((u) => u.searchParams.get('listingType') === 'primary'), suffix).toBe(true)
    }
    view.unmount()

    const on = serve({ trending: [listingRow()], listings: [[listingRow()]], flags: { 'dapps-shop-marketplace-features': true } })
    // A signed-in player, not a guest: the HUD offers the Marketplace to no one before the profile says which.
    renderShop({ profile: fakeProfileState({ data: { address: '0x00000000000000000000000000000000000ab47f', name: 'Mojito', hasClaimedName: true, isGuest: false } }) })
    expect(await findCard('Golden Armor')).toBeInTheDocument()
    await waitFor(() => expect(calls(on, '/v3/catalog/unified').some((u) => !u.searchParams.has('listingType'))).toBe(true))
  })

  it('shows the All home with its sections', async () => {
    serve({ trending: [listingRow()], listings: [[listingRow({ itemId: '2', name: 'Pixel Hoodie' })]] })
    renderShop()
    await openTab('All')
    expect(await findCard('Golden Armor')).toBeInTheDocument()
    expect(await findCard('Pixel Hoodie')).toBeInTheDocument()
    expect(screen.getByRole('region', { name: 'Trending' })).toBeInTheDocument()
    expect(screen.getByRole('region', { name: 'New' })).toBeInTheDocument()
  })

  /**
   * The catalogue moved off its defaults (a category and a sort), then the All home's `row` VIEW ALL: the catalogue as it
   * opens, newest first and on sale, read again. Its first page failed when the Shop opened, so no cached default page
   * can stand in for the read the click makes.
   */
  async function viewAllFromOffDefaults(row: 'New' | 'Trending'): Promise<{ after: URL[] }> {
    const f = serve({ trending: [listingRow()], listings: ['down', [listingRow()]] })
    renderShop()
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').length).toBeGreaterThan(0))
    await userEvent.click(await screen.findByRole('button', { name: 'Upper body' }, { timeout: 5000 }))
    await userEvent.click(screen.getByRole('button', { name: 'Sort by: Newest' }))
    await userEvent.click(screen.getByText('Cheapest'))
    await waitFor(() => {
      const last = calls(f, '/v3/catalog/unified').at(-1)!
      expect([last.searchParams.get('sortBy'), last.searchParams.get('wearableCategory')]).toEqual(['cheapest', 'upper_body'])
    })
    await openTab('All')
    const region = await screen.findByRole('region', { name: row }, { timeout: 5000 })
    await within(region).findAllByText('Golden Armor', {}, { timeout: 5000 })
    const before = calls(f, '/v3/catalog/unified').length
    await userEvent.click(within(region).getByRole('button', { name: /view all/i }))
    expect(screen.getByRole('tab', { name: 'Wearables' })).toHaveAttribute('aria-selected', 'true')
    expect(screen.queryByRole('region', { name: row })).toBeNull()
    expect(screen.getByRole('button', { name: 'Sort by: Newest' })).toBeInTheDocument()
    const categories = screen.getByRole('group', { name: 'Categories' })
    expect(within(categories).getByRole('button', { name: 'All' })).toHaveAttribute('aria-pressed', 'true')
    expect(within(categories).getByRole('button', { name: 'Upper body' })).toHaveAttribute('aria-pressed', 'false')
    const opened = (u: URL): boolean => u.searchParams.get('category') === 'wearable' && u.searchParams.get('skip') === '0'
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').slice(before).some(opened)).toBe(true))
    return { after: calls(f, '/v3/catalog/unified').slice(before).filter(opened) }
  }

  it("sends New's VIEW ALL to the wearables on sale, newest first", async () => {
    const { after } = await viewAllFromOffDefaults('New')
    const read = after.at(-1)!
    expect([read.searchParams.get('sortBy'), read.searchParams.get('onSale'), read.searchParams.get('wearableCategory')]).toEqual(['newest', 'true', null])
  })

  it("sends Trending's VIEW ALL to the catalogue as it opens, as the web Shop does", async () => {
    // The catalogue's default, what is on sale: there is no trending order to keep.
    const { after } = await viewAllFromOffDefaults('Trending')
    const read = after.at(-1)!
    expect([read.searchParams.get('sortBy'), read.searchParams.get('onSale'), read.searchParams.get('wearableCategory')]).toEqual(['newest', 'true', null])
  })

  it('shows what was searched for on the All home in the catalogue', async () => {
    const f = serve({ trending: [listingRow()], listings: [[listingRow()]], catalogue: [[catalogueRow()]] })
    renderShop()
    await openTab('All')
    await userEvent.type(screen.getByPlaceholderText('Search'), 'armor')
    await waitFor(() => expect(screen.getByRole('tab', { name: 'Wearables' })).toHaveAttribute('aria-selected', 'true'))
    expect(await screen.findByText(/Results for ‘armor’/)).toBeInTheDocument()
    await waitFor(() => expect(calls(f, '/v3/catalog/items').at(-1)!.searchParams.get('search')).toBe('armor'))
  })

  it('keeps the rows that loaded and offers Retry on the one that failed', async () => {
    const f = serve({ trending: 'down', listings: [[listingRow({ itemId: '2', name: 'Pixel Hoodie' })]] })
    renderShop()
    await openTab('All')
    expect(await findCard('Pixel Hoodie')).toBeInTheDocument()
    const trending = await screen.findByRole('region', { name: 'Trending' })
    expect(within(trending).getByRole('alert')).toHaveTextContent('Couldn’t load these items.')
    const before = calls(f, '/v3/catalog/trending').length
    await userEvent.click(within(trending).getByRole('button', { name: 'Retry' }))
    await waitFor(() => expect(calls(f, '/v3/catalog/trending').length).toBeGreaterThan(before))
  })

  it("pages the home's rows with the pagination-carrousel: a dot per page, and arrows beside them", async () => {
    const rows = Array.from({ length: 8 }, (_, i) => listingRow({ itemId: String(i + 1), name: `Item ${i + 1}` }))
    serve({ trending: rows, listings: [rows] })
    renderShop()
    await openTab('All')
    const trending = await screen.findByRole('region', { name: 'Trending' })
    await within(trending).findByText('Item 1', {}, { timeout: 5000 })
    expect(within(trending).getByRole('group', { name: 'Trending pages' })).toBeInTheDocument()
    expect(within(trending).getByRole('button', { name: 'Trending page 1' })).toHaveAttribute('aria-current', 'true')
    expect(within(trending).getByRole('button', { name: 'Trending page 2' })).not.toHaveAttribute('aria-current', 'true')
    // jsdom lays nothing out, so the paging itself is PagedRail's own tests' (and the browser build's)
    expect(within(trending).getByRole('button', { name: 'Previous Trending' })).toBeDisabled()
    expect(within(trending).getByRole('button', { name: 'Next Trending' })).toBeEnabled()
  })

  it('says so when the All home has nothing to show', async () => {
    serve({ trending: [], listings: [[]], outfits: [] })
    renderShop()
    await openTab('All')
    expect(await screen.findByText('Nothing on sale right now', {}, { timeout: 5000 })).toBeInTheDocument()
  })

  it('lets a newer pick win over an outfit still loading', async () => {
    let release: () => void = () => {}
    const f = serve({
      outfits: [{ id: 'o1', name: 'Neon Night', thumbnailHash: '', items: [{ contractAddress: CONTRACT, itemId: '1' }], gradientFrom: '#ff0000', gradientTo: '#0000ff' }],
      trending: [listingRow({ itemId: '2', name: 'Moonwalk', category: 'emote' })],
      byIds: [catalogueRow()]
    })
    const served = f.getMockImplementation() as (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>
    f.mockImplementation(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(String(input), location.href)
      if (url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id')) await new Promise<void>((r) => (release = r))
      return served(input, init)
    })
    const { props } = renderShop()
    await openTab('All')
    await userEvent.click(await screen.findByRole('button', { name: 'Try on Neon Night' }, { timeout: 5000 }))
    // An emote (no try-on yet) picked while the outfit's items are still on their way.
    await userEvent.click(await screen.findByRole('button', { name: 'Moonwalk' }))
    expect(screen.getByRole('complementary', { name: 'Moonwalk' })).toBeInTheDocument()
    release()
    await new Promise((r) => setTimeout(r, 50))
    expect(props.preview).not.toHaveBeenCalledWith([BODY, ARMOR_URN])
    expect(screen.getByRole('complementary', { name: 'Moonwalk' })).toBeInTheDocument()
  })

  it("doesn't dress the avatar in an outfit whose items answer after the Shop closed", async () => {
    let release: () => void = () => {}
    const f = serve({
      outfits: [{ id: 'o1', name: 'Neon Night', thumbnailHash: '', items: [{ contractAddress: CONTRACT, itemId: '1' }], gradientFrom: '#ff0000', gradientTo: '#0000ff' }],
      byIds: [catalogueRow()]
    })
    const served = f.getMockImplementation() as (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>
    f.mockImplementation(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(String(input), location.href)
      if (url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id')) await new Promise<void>((r) => (release = r))
      return served(input, init)
    })
    const { props, rerender } = renderShop()
    await openTab('All')
    await userEvent.click(await screen.findByRole('button', { name: 'Try on Neon Night' }, { timeout: 5000 }))
    rerender({ shop: { open: false, toggle: vi.fn() } })
    release()
    await new Promise((r) => setTimeout(r, 50))
    expect(props.preview).not.toHaveBeenCalledWith([BODY, ARMOR_URN])
  })

  // An outfit of two items: the Golden Armor and a pair of boots.
  const TWO_PIECE = { id: 'o1', name: 'Neon Night', thumbnailHash: '', items: [{ contractAddress: CONTRACT, itemId: '1' }, { contractAddress: CONTRACT, itemId: '2' }], gradientFrom: '#ff0000', gradientTo: '#0000ff' }
  const boots = (over: Record<string, unknown> = {}): Record<string, unknown> => catalogueRow({ id: `${CONTRACT}-2`, itemId: '2', name: 'Silver Boots', priceCredits: 250, ...over })
  const outfitTile = async (): Promise<HTMLElement> => (await screen.findByRole('button', { name: 'Try on Neon Night' }, { timeout: 5000 })).parentElement!

  it('heads the outfits with Buy the Look, and keeps Filters and Sort to the catalogue and the search where it searches', async () => {
    serve({ outfits: [TWO_PIECE], byIds: [catalogueRow(), boots()] })
    renderShop()
    await openTab('All')
    expect(await screen.findByRole('heading', { name: 'Buy the Look' }, { timeout: 5000 })).toBeInTheDocument()
    // the home searches the catalogue, but its filters and sort are the catalogue's own
    expect(screen.getByPlaceholderText('Search')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Filters' })).toBeNull()
    expect(screen.queryByRole('button', { name: /^Sort by/ })).toBeNull()
    await openTab('Emotes')
    expect(screen.getByRole('button', { name: 'Filters' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: /^Sort by/ })).toBeInTheDocument()
    // favourites have nothing to search
    await userEvent.click(screen.getByRole('tab', { name: 'Favourites' }))
    expect(screen.queryByPlaceholderText(/^Search/)).toBeNull()
    expect(screen.queryByRole('button', { name: 'Filters' })).toBeNull()
  })

  it('counts an outfit’s items and prices them when every one sells in credits', async () => {
    serve({ outfits: [TWO_PIECE], byIds: [catalogueRow(), boots()] })
    renderShop()
    await openTab('All')
    const tile = await outfitTile()
    expect(within(tile).getByText('2 Items')).toBeInTheDocument()
    expect(await within(tile).findByText('750')).toBeInTheDocument()
  })

  it('sends an outfit to the web Shop on its BUY outside the web shell, after asking', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    serve({ outfits: [TWO_PIECE], byIds: [catalogueRow(), boots()] })
    renderShop()
    await openTab('All')
    await userEvent.click(within(await outfitTile()).getByRole('button', { name: 'Buy Neon Night' }))
    const dialog = await screen.findByRole('dialog', {}, { timeout: 5000 })
    expect(within(dialog).getByText('You will be redirected to the web Shop')).toBeInTheDocument()
    await userEvent.click(within(dialog).getByRole('button', { name: 'CONTINUE' }))
    expect(open).toHaveBeenCalledWith(expect.stringContaining('/shop/items/outfits/o1'), '_blank', 'noopener')
  })

  it('leaves an outfit unpriced when one of its items doesn’t sell in credits or didn’t load', async () => {
    const f = serve({ outfits: [TWO_PIECE], byIds: [catalogueRow(), boots({ priceCredits: 0, price: null, isOnSale: false })] })
    renderShop()
    await openTab('All')
    const tile = await outfitTile()
    await waitFor(() => expect(within(tile).getByText('2 Items')).toBeInTheDocument())
    // The outfit's items were asked for, and their answer had its turn to land.
    await waitFor(() => expect(calls(f, '/v3/catalog/items').some((u) => u.searchParams.has('id'))).toBe(true))
    await new Promise((r) => setTimeout(r, 50))
    expect(within(tile).queryByText('500')).toBeNull()
    expect(within(tile).queryByText('750')).toBeNull()
  })

  it('leaves an outfit unpriced when one of its items is missing from the catalogue', async () => {
    const f = serve({ outfits: [TWO_PIECE], byIds: [catalogueRow()] })
    renderShop()
    await openTab('All')
    const tile = await outfitTile()
    await waitFor(() => expect(calls(f, '/v3/catalog/items').some((u) => u.searchParams.has('id'))).toBe(true))
    await new Promise((r) => setTimeout(r, 50))
    expect(within(tile).getByText('2 Items')).toBeInTheDocument()
    expect(within(tile).queryByText('500')).toBeNull()
  })

  it('dresses the avatar in an outfit, keeping the body shape', async () => {
    serve({
      outfits: [{ id: 'o1', name: 'Neon Night', thumbnailHash: '', items: [{ contractAddress: CONTRACT, itemId: '1' }], gradientFrom: '#ff0000', gradientTo: '#0000ff' }],
      byIds: [catalogueRow()]
    })
    const { props } = renderShop()
    await openTab('All')
    await userEvent.click(await screen.findByRole('button', { name: 'Try on Neon Night' }, { timeout: 5000 }))
    await waitFor(() => expect(props.preview).toHaveBeenLastCalledWith([BODY, ARMOR_URN]))
  })

  // The Ethereum item at the Golden Armor's address and ID, which the catalogue lists first.
  const ETHEREUM_URN = 'urn:decentraland:ethereum:collections-v1:twin_collection:twin_armor'
  const ethereumTwin = (): Record<string, unknown> => catalogueRow({ name: 'Ethereum Armor', network: 'ETHEREUM', chainId: 1, urn: ETHEREUM_URN })
  const namedOutfit = (network?: string) => ({
    id: 'o1',
    name: 'Neon Night',
    thumbnailHash: '',
    items: [{ contractAddress: CONTRACT, itemId: '1', ...(network ? { network } : {}) }],
    gradientFrom: '#ff0000',
    gradientTo: '#0000ff'
  })

  it('dresses the avatar in the item an outfit names on its network, not the other network’s at its address', async () => {
    // The Polygon twin listed first: a lookup by contract and ID alone would take it.
    serve({ outfits: [namedOutfit('ETHEREUM')], byIds: [catalogueRow(), ethereumTwin()] })
    const { props } = renderShop()
    await openTab('All')
    await userEvent.click(await screen.findByRole('button', { name: 'Try on Neon Night' }, { timeout: 5000 }))
    await waitFor(() => expect(props.preview).toHaveBeenLastCalledWith([BODY, ETHEREUM_URN]))
    expect(props.preview).not.toHaveBeenCalledWith([BODY, ARMOR_URN])
  })

  for (const [order, first, second, worn] of [
    ['the Ethereum one first', 'ETHEREUM', 'MATIC', ETHEREUM_URN],
    ['the Polygon one first', 'MATIC', 'ETHEREUM', ARMOR_URN]
  ] as const) {
    it(`dresses the avatar in one of two named twins in one slot (${order})`, async () => {
      const twins = { ...namedOutfit(), items: [{ contractAddress: CONTRACT, itemId: '1', network: first }, { contractAddress: CONTRACT, itemId: '1', network: second }] }
      serve({ outfits: [twins], byIds: [catalogueRow(), ethereumTwin()] })
      const { props } = renderShop()
      await openTab('All')
      await userEvent.click(await screen.findByRole('button', { name: 'Try on Neon Night' }, { timeout: 5000 }))
      await waitFor(() => expect(props.preview).toHaveBeenLastCalledWith([BODY, worn]))
    })
  }

  it('dresses the avatar in both named twins when they sit in two slots', async () => {
    const twins = { ...namedOutfit(), items: [{ contractAddress: CONTRACT, itemId: '1', network: 'ETHEREUM' }, { contractAddress: CONTRACT, itemId: '1', network: 'MATIC' }] }
    const hat = { ...ethereumTwin(), data: { wearable: { category: 'hat', bodyShapes: [], isSmart: false } } }
    serve({ outfits: [twins], byIds: [catalogueRow(), hat] })
    const { props } = renderShop()
    await openTab('All')
    await userEvent.click(await screen.findByRole('button', { name: 'Try on Neon Night' }, { timeout: 5000 }))
    await waitFor(() => expect(props.preview).toHaveBeenLastCalledWith([BODY, ETHEREUM_URN, ARMOR_URN]))
  })

  it('dresses the avatar in none of an Ethereum item the catalogue sends without a URN, never in its Polygon twin', async () => {
    const { urn: _, ...bare } = ethereumTwin()
    serve({ outfits: [namedOutfit('ETHEREUM')], byIds: [catalogueRow(), bare] })
    const { props } = renderShop()
    await openTab('All')
    await userEvent.click(await screen.findByRole('button', { name: 'Try on Neon Night' }, { timeout: 5000 }))
    await waitFor(() => expect(props.preview).toHaveBeenLastCalledWith([BODY]))
    expect(props.preview).not.toHaveBeenCalledWith([BODY, ARMOR_URN])
  })

  it('dresses the avatar in none of an outfit item saved without a network when both networks have one', async () => {
    serve({ outfits: [namedOutfit()], byIds: [catalogueRow(), ethereumTwin()] })
    const { props } = renderShop()
    await openTab('All')
    await userEvent.click(await screen.findByRole('button', { name: 'Try on Neon Night' }, { timeout: 5000 }))
    await waitFor(() => expect(props.preview).toHaveBeenLastCalledWith([BODY]))
    expect(props.preview).not.toHaveBeenCalledWith([BODY, ARMOR_URN])
    expect(props.preview).not.toHaveBeenCalledWith([BODY, ETHEREUM_URN])
  })

  it('lists the wearables on sale a page at a time, with their credits price and creator', async () => {
    const f = serve({ listings: [[listingRow()]], total: 120 })
    renderShop()
    await openTab('Wearables')
    const card = await cardOf()
    expect(within(card).getByText('500')).toBeInTheDocument()
    expect(within(card).getByText('epic')).toBeInTheDocument()
    expect(within(card).getByText('0x2222…2222')).toBeInTheDocument()
    const q = calls(f, '/v3/catalog/unified').at(-1)!.searchParams
    expect(q.get('category')).toBe('wearable')
    expect(q.get('first')).toBe(String(SHOP_PAGE_SIZE))
    expect(q.get('skip')).toBe('0')
    await userEvent.click(screen.getByRole('button', { name: '2' }))
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').at(-1)!.searchParams.get('skip')).toBe(String(SHOP_PAGE_SIZE)))
  })

  it('prices a resale in MANA', async () => {
    serve({ listings: [[listingRow({ listingType: 'secondary', tokenId: '7', tradeId: 'trade-1', priceCredits: 0, manaWei: '12500000000000000000' })]] })
    renderShop()
    await openTab('Wearables')
    expect(within(await cardOf()).getByText('12.5')).toBeInTheDocument()
  })

  it('tags a discounted credits price and strikes the price before it, on the card and in its panel, while creator sales are on', async () => {
    serve({ listings: [[listingRow({ priceCredits: 400, compareAtCredits: 500 })]], flags: { 'dapps-shop-creator-sales': true } })
    renderShop()
    await openTab('Wearables')
    // The flag arrives with the flags file; the page asks again for the discounted prices once it has.
    await screen.findByText('-20%', {}, { timeout: 5000 })
    const card = await cardOf()
    expect(within(card).getByText('-20%')).toBeInTheDocument()
    expect(within(card).getByText('400')).toBeInTheDocument()
    // The price before the sale, struck through and read as such.
    expect(within(card).getByText('500').tagName).toBe('S')
    expect(within(card).getByText('500')).toHaveTextContent('Was 500')
    // Read as one price: the sale's, then the one before it.
    expect(within(card).getByText('400')).toHaveTextContent(/^400 Was 500$/)
    await userEvent.click(screen.getByRole('button', { name: 'Golden Armor' }))
    const panel = screen.getByRole('complementary', { name: 'Golden Armor' })
    expect(within(panel).getByText('-20%')).toBeInTheDocument()
    expect(within(panel).getByText('400')).toBeInTheDocument()
    expect(within(panel).getByText('500').tagName).toBe('S')
  })

  it('shows a sale that has already ended at the price before it, alone, on the card and in its panel', async () => {
    const ended = Math.floor(Date.now() / 1000) - 60
    serve({ listings: [[listingRow({ priceCredits: 400, compareAtCredits: 500, saleEndsAt: ended })]], flags: { 'dapps-shop-creator-sales': true } })
    renderShop()
    await openTab('Wearables')
    const card = await cardOf()
    // The item costs its price before the sale again, not the sale's.
    expect(within(card).getByText('500')).toBeInTheDocument()
    expect(within(card).queryByText('400')).toBeNull()
    expect(within(card).queryByText('-20%')).toBeNull()
    expect(card.querySelector('s')).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'Golden Armor' }))
    const panel = screen.getByRole('complementary', { name: 'Golden Armor' })
    expect(within(panel).queryByText('-20%')).toBeNull()
    expect(panel.querySelector('s')).toBeNull()
    expect(within(panel).getByText('500')).toBeInTheDocument()
  })

  it('takes a sale\'s tag and struck price off the card and the open panel as the sale ends, back at the price before it', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true, toFake: ['Date', 'setTimeout', 'clearTimeout'] })
    try {
      const ends = Math.floor(Date.now() / 1000) + 120
      serve({ listings: [[listingRow({ priceCredits: 400, compareAtCredits: 500, saleEndsAt: ends })]], flags: { 'dapps-shop-creator-sales': true } })
      renderShop()
      const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime })
      await user.click(screen.getByRole('tab', { name: 'Wearables' }))
      await screen.findByText('-20%', {}, { timeout: 5000 })
      const card = await cardOf()
      await user.click(screen.getByRole('button', { name: 'Golden Armor' }))
      const panel = screen.getByRole('complementary', { name: 'Golden Armor' })
      expect(within(panel).getByText('-20%')).toBeInTheDocument()
      expect(within(card).getByText('500').tagName).toBe('S')
      await act(() => vi.advanceTimersByTimeAsync(121_000))
      expect(screen.queryByText('-20%')).toBeNull()
      expect(card.querySelector('s')).toBeNull()
      expect(panel.querySelector('s')).toBeNull()
      expect(within(panel).getByText('500')).toBeInTheDocument()
      expect(within(card).getByText('500')).toBeInTheDocument()
      expect(within(card).queryByText('400')).toBeNull()
    } finally {
      vi.useRealTimers()
    }
  })

  it('judges a sale read again by its new end, not by the time the card was first drawn', () => {
    vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] })
    try {
      const sale = (credits: number, endsIn: number): CatalogItem =>
        ({ id: 'trade-1', tradeId: 'trade-1', listingType: 'primary', name: 'Golden Armor', creator: CREATOR, contractAddress: CONTRACT, itemId: '1', category: 'wearable', rarity: 'epic', network: 'MATIC', chainId: 137, thumbnail: '', priceCredits: credits, compareAtCredits: 500, saleEndsAt: Date.now() + endsIn, available: 35, onSale: true }) as CatalogItem
      const { result, rerender } = renderHook(({ item }) => useShownPrice(item), { initialProps: { item: sale(400, 20 * 60_000) } })
      expect(result.current.tag).toBe('-20%')
      act(() => vi.advanceTimersByTime(10 * 60_000))
      // Read again ten minutes later: a deeper cut with ten seconds left.
      rerender({ item: sale(350, 10_000) })
      expect(result.current.tag).toBe('-30%')
      act(() => vi.advanceTimersByTime(11_000))
      expect(result.current.tag).toBeUndefined()
      expect(result.current.price).toMatchObject({ kind: 'credits', credits: 500, compareAt: null })
      // An end that is no time (a malformed feed) shows no sale, and draws once.
      let renders = 0
      const malformed = renderHook(() => {
        renders++
        return useShownPrice({ ...sale(400, 60_000), saleEndsAt: Number.NaN })
      })
      expect(malformed.result.current.tag).toBeUndefined()
      act(() => vi.advanceTimersByTime(1_000))
      expect(renders).toBe(1)
    } finally {
      vi.useRealTimers()
    }
  })

  it('keeps a sale ending more than 24.8 days out until its end, past setTimeout\'s longest wait', () => {
    vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] })
    try {
      const DAY = 24 * 3600_000
      const item = { id: 'trade-1', tradeId: 'trade-1', listingType: 'primary', name: 'Golden Armor', creator: CREATOR, contractAddress: CONTRACT, itemId: '1', category: 'wearable', rarity: 'epic', network: 'MATIC', chainId: 137, thumbnail: '', priceCredits: 400, compareAtCredits: 500, saleEndsAt: Date.now() + 30 * DAY, available: 35, onSale: true } as CatalogItem
      const { result } = renderHook(() => useShownPrice(item))
      // The first wait is capped at 2^31-1 ms (about 24.8 days); it wakes, finds the sale still on, and waits again.
      act(() => vi.advanceTimersByTime(25 * DAY))
      expect(result.current.tag).toBe('-20%')
      // Its end, and the 50 ms the wake allows past it.
      act(() => vi.advanceTimersByTime(5 * DAY + 100))
      expect(result.current.tag).toBeUndefined()
      expect(result.current.price).toMatchObject({ kind: 'credits', credits: 500, compareAt: null })
    } finally {
      vi.useRealTimers()
    }
  })

  it('shows neither a sale tag nor a struck price off sale', async () => {
    serve({ listings: [[listingRow({ priceCredits: 400, compareAtCredits: 500 })]] })
    renderShop()
    await openTab('Wearables')
    const card = await cardOf()
    // Creator sales off: the listing's price before the sale is its price.
    expect(within(card).getByText('500')).toBeInTheDocument()
    expect(within(card).queryByText(/^-\d+%$/)).toBeNull()
    expect(card.querySelector('s')).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'Golden Armor' }))
    const panel = screen.getByRole('complementary', { name: 'Golden Armor' })
    expect(within(panel).queryByText(/^-\d+%$/)).toBeNull()
    expect(panel.querySelector('s')).toBeNull()
  })

  it('narrows by category, rarity and price', async () => {
    const f = serve({ listings: [[listingRow()]] })
    renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.click(screen.getByRole('button', { name: 'Upper body' }))
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').at(-1)!.searchParams.get('wearableCategory')).toBe('upper_body'))
    await userEvent.click(screen.getByRole('button', { name: 'Filters' }))
    await userEvent.click(screen.getByRole('button', { name: 'epic' }))
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').at(-1)!.searchParams.get('rarity')).toBe('epic'))
    fireEvent.change(screen.getByRole('textbox', { name: 'Minimum price' }), { target: { value: '100' } })
    fireEvent.blur(screen.getByRole('textbox', { name: 'Minimum price' }))
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').at(-1)!.searchParams.get('minPriceCredits')).toBe('100'))
  })

  it('sorts by the option picked', async () => {
    const f = serve({ listings: [[listingRow()]] })
    renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.click(screen.getByRole('button', { name: 'Sort by: Newest' }))
    await userEvent.click(screen.getByText('Cheapest'))
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').at(-1)!.searchParams.get('sortBy')).toBe('cheapest'))
  })

  it('searches every status, counts the results and leaves the search', async () => {
    const f = serve({ listings: [[listingRow()]], catalogue: [[catalogueRow()]] })
    renderShop()
    await openTab('Wearables')
    await findCard()
    // A search reads every status, as the web Shop's does: the catalogue's own feed.
    fireEvent.change(screen.getByPlaceholderText('Search'), { target: { value: '  Armor ' } })
    await waitFor(() => expect(calls(f, '/v3/catalog/items').at(-1)!.searchParams.get('search')).toBe('armor'))
    expect(calls(f, '/v3/catalog/items').at(-1)!.searchParams.get('sortBy')).toBe('relevance')
    expect(await screen.findByText('Results for ‘armor’ (1)')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Exit search' }))
    await waitFor(() => expect(screen.queryByText(/Results for/)).toBeNull())
  })

  it('suggests items and collections under the search, and a suggested item opens its panel', async () => {
    const f = serve({
      listings: [[listingRow()]],
      catalogue: [[catalogueRow()]],
      byIds: [catalogueRow()],
      suggest: {
        items: { data: [{ ...catalogueRow(), creatorName: 'Smith' }], total: 7 },
        collections: { data: [{ contractAddress: CONTRACT, name: 'Armory Set', creator: CREATOR, creatorName: null }] }
      }
    })
    renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.type(screen.getByPlaceholderText('Search'), 'gold')
    const panel = await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })
    await waitFor(() => expect(calls(f, '/v3/catalog/suggest').at(-1)?.searchParams.get('search')).toBe('gold'))
    const items = within(panel).getByRole('group', { name: 'Items' })
    const item = await within(items).findByRole('option', { name: /Golden Armor/ })
    // The typed word in bold, and the creator's name
    expect(within(item).getByText('Gold', { selector: 'strong' })).toBeInTheDocument()
    expect(within(item).getByText('By Smith')).toBeInTheDocument()
    const collections = within(panel).getByRole('group', { name: 'Collections' })
    expect(within(collections).getByRole('option', { name: /Armory Set/ })).toHaveTextContent('By 0x2222')
    // See all counts what the grid shows for this text (one row), not the suggestions' own total across categories
    expect(await within(panel).findByRole('option', { name: 'See all 1 result' })).toBeInTheDocument()
    expect(within(panel).queryByRole('option', { name: /See all 7/ })).toBeNull()
    await userEvent.click(item)
    expect(await screen.findByRole('complementary', { name: 'Golden Armor' })).toBeInTheDocument()
    expect(screen.queryByRole('listbox', { name: 'Search suggestions' })).toBeNull()
    // Read again with its running sale before it is shown
    expect(calls(f, '/v3/catalog/items').some((u) => u.searchParams.has('id'))).toBe(true)
  })

  it('drives the suggestions as a combobox: the arrows mark an option with the focus kept in the field, Enter picks it, and Cancel closes them', async () => {
    serve({
      listings: [[listingRow()]],
      catalogue: [[catalogueRow()]],
      byIds: [catalogueRow()],
      suggest: {
        items: { data: [catalogueRow()], total: 1 },
        collections: { data: [{ contractAddress: CONTRACT, name: 'Armory Set', creator: CREATOR, creatorName: 'Smith' }] }
      }
    })
    renderShop()
    await openTab('Wearables')
    await findCard()
    const field = screen.getByPlaceholderText('Search')
    await userEvent.type(field, 'arm')
    const panel = await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })
    const item = await within(panel).findByRole('option', { name: /Golden Armor/ })
    await waitFor(() => expect(item).not.toHaveAttribute('aria-disabled', 'true'))
    expect(field).toHaveAttribute('role', 'combobox')
    expect(field).toHaveAttribute('aria-expanded', 'true')
    expect(field).toHaveAttribute('aria-controls', panel.id)
    await userEvent.keyboard('{ArrowDown}')
    expect(field).toHaveFocus()
    expect(field).toHaveAttribute('aria-activedescendant', item.id)
    expect(item).toHaveAttribute('aria-selected', 'true')
    await userEvent.keyboard('{ArrowDown}')
    const armory = within(panel).getByRole('option', { name: /Armory Set/ })
    expect(field).toHaveAttribute('aria-activedescendant', armory.id)
    await userEvent.keyboard('{ArrowUp}{ArrowUp}')
    expect(field).not.toHaveAttribute('aria-activedescendant')
    // The cancel key in the field closes the open panel and stops there: the field keeps its focus, and the session's
    // window handler (which blurs a field on that key, and then the engine's Cancel closes the Shop) never sees it
    const sessionKeys = vi.fn()
    window.addEventListener('keydown', sessionKeys)
    try {
      await userEvent.keyboard('{Escape}')
      expect(screen.queryByRole('listbox', { name: 'Search suggestions' })).toBeNull()
      expect(field).toHaveAttribute('aria-expanded', 'false')
      expect(field).toHaveFocus()
      expect(sessionKeys).not.toHaveBeenCalled()
      // With the panel closed, the next press is the session's, as for any field
      await userEvent.keyboard('{Escape}')
      expect(sessionKeys).toHaveBeenCalledTimes(1)
    } finally {
      window.removeEventListener('keydown', sessionKeys)
    }
    // A Cancel reaching the session with the panel open closes it first, as its own cancel layer
    await userEvent.type(field, 'o')
    await screen.findByRole('listbox', { name: 'Search suggestions' })
    act(() => void expect(dispatchCancelLayer()).toBe(true))
    expect(screen.queryByRole('listbox', { name: 'Search suggestions' })).toBeNull()
    // Typing opens them again; Enter on the active collection searches by its name
    await userEvent.type(field, 'r')
    const again = await within(await screen.findByRole('listbox', { name: 'Search suggestions' })).findByRole('option', { name: /Armory Set/ })
    await waitFor(() => expect(again).not.toHaveAttribute('aria-disabled', 'true'))
    await userEvent.keyboard('{ArrowDown}{ArrowDown}{Enter}')
    expect(field).toHaveValue('Armory Set')
    expect(screen.queryByRole('listbox', { name: 'Search suggestions' })).toBeNull()
  })

  it('picks a row with the pointer without the field losing its focus, and closes the suggestions on Enter with none marked', async () => {
    serve({ listings: [[listingRow()]], catalogue: [[catalogueRow()]], byIds: [catalogueRow()], suggest: { items: { data: [catalogueRow()], total: 1 }, collections: { data: [] } } })
    renderShop()
    await openTab('Wearables')
    await findCard()
    const field = screen.getByPlaceholderText('Search')
    await userEvent.type(field, 'gold')
    const panel = await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })
    // A press on the panel's padding or a header leaves the focus in the field and the panel open
    fireEvent.mouseDown(panel)
    expect(field).toHaveFocus()
    expect(screen.getByRole('listbox', { name: 'Search suggestions' })).toBeInTheDocument()
    await userEvent.keyboard('{Enter}')
    expect(screen.queryByRole('listbox', { name: 'Search suggestions' })).toBeNull()
    await userEvent.type(field, 'e')
    const option = await within(await screen.findByRole('listbox', { name: 'Search suggestions' })).findByRole('option', { name: /Golden Armor/ })
    await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
    await userEvent.click(option)
    expect(await screen.findByRole('complementary', { name: 'Golden Armor' })).toBeInTheDocument()
  })

  it('confirms a suggestion that names no network under the read row’s own network, over the grid’s older copy', async () => {
    let release: (() => void) | null = null
    const { network: _n, chainId: _c, ...bare } = catalogueRow() as Record<string, unknown>
    const base = serve({ listings: [[listingRow()]], suggest: { items: { data: [bare], total: 1 }, collections: { data: [] } } })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = new URL(String(input instanceof Request ? input.url : input), location.href)
        if (url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id')) {
          await new Promise<void>((done) => (release = done))
          return Response.json({ data: [{ ...catalogueRow(), priceCredits: 250 }] })
        }
        if (url.pathname.endsWith('/v3/catalog/items')) return Response.json({ data: [{ ...catalogueRow(), priceCredits: 500 }], total: 1 })
        return (base as unknown as typeof fetch)(input, init)
      })
    )
    renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.type(screen.getByPlaceholderText('Search'), 'gold')
    expect(await screen.findByText('Results for ‘gold’ (1)')).toBeInTheDocument()
    const option = await within(await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })).findByRole('option', { name: /Golden Armor/ })
    await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
    await userEvent.click(option)
    await waitFor(() => expect(release).not.toBeNull())
    await act(async () => release!())
    const panel = (): HTMLElement => screen.getByRole('complementary', { name: 'Golden Armor' })
    await waitFor(() => expect(within(panel()).getByRole('button', { name: 'Buy item' })).toBeEnabled())
    expect(within(panel()).getByText('250')).toBeInTheDocument()
    expect(within(panel()).queryByText('500')).toBeNull()
  })

  it('lists both network twins of one id as two suggestions, each opening its own item', async () => {
    const ethereum = catalogueRow({ name: 'Ethereum Armor', network: 'ETHEREUM', chainId: 1 })
    serve({
      listings: [[listingRow({ itemId: '9', name: 'Other Item' })]],
      catalogue: [[catalogueRow({ id: `${CONTRACT}-9`, itemId: '9', name: 'Other Item' })]],
      byIds: [ethereum, catalogueRow()],
      suggest: { items: { data: [catalogueRow(), ethereum], total: 2 }, collections: { data: [] } }
    })
    renderShop()
    await openTab('Wearables')
    await findCard('Other Item')
    await userEvent.type(screen.getByPlaceholderText('Search'), 'armor')
    const panel = await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })
    const golden = await within(panel).findByRole('option', { name: /Golden Armor/ })
    expect(within(panel).getByRole('option', { name: /Ethereum Armor/ })).toBeInTheDocument()
    await waitFor(() => expect(golden).not.toHaveAttribute('aria-disabled', 'true'))
    await userEvent.click(within(panel).getByRole('option', { name: /Ethereum Armor/ }))
    expect(await screen.findByRole('complementary', { name: 'Ethereum Armor' })).toBeInTheDocument()
  })

  it('keeps a suggested item on its own network when another network has the same contract and item id', async () => {
    const polygon = { ...catalogueRow(), creatorName: 'Smith' }
    const ethereum = catalogueRow({ name: 'Ethereum Armor', network: 'ETHEREUM', chainId: 1 })
    const cases: { suggested: Record<string, unknown>; name: string; other: string; byIds: Record<string, unknown>[]; expected: string }[] = [
      { suggested: polygon, name: 'Golden Armor', other: 'Ethereum Armor', byIds: [ethereum, { ...catalogueRow(), name: 'Golden Armor Read' }], expected: 'Golden Armor Read' },
      {
        suggested: { ...ethereum, creatorName: null },
        name: 'Ethereum Armor',
        other: 'Golden Armor',
        byIds: [{ ...catalogueRow(), name: 'Golden Armor Read' }, { ...ethereum, name: 'Ethereum Armor Read' }],
        expected: 'Ethereum Armor Read'
      }
    ]
    for (const { suggested, name, other, byIds, expected } of cases) {
      // The grid lists the other network's row under the same id (and the feed under it, an item of its own)
      serve({
        listings: [[listingRow({ itemId: '9', name: 'Other Item' })]],
        catalogue: [[suggested === polygon ? ethereum : catalogueRow()]],
        byIds,
        suggest: { items: { data: [suggested], total: 1 }, collections: { data: [] } }
      })
      const view = renderShop()
      await openTab('Wearables')
      await findCard('Other Item')
      await userEvent.type(screen.getByPlaceholderText('Search'), 'armor')
      const panel = await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })
      const row = await within(panel).findByRole('option', { name: new RegExp(name) })
      await waitFor(() => expect(row).not.toHaveAttribute('aria-disabled', 'true'))
      await userEvent.click(row)
      await waitFor(() => expect(screen.getByRole('complementary').getAttribute('aria-label')).toBe(expected))
      expect(screen.queryByRole('complementary', { name: other })).toBeNull()
      view.unmount()
      vi.unstubAllGlobals()
    }
  })

  it('opens a suggested item at once and lets a late sale read change nothing once the Shop closed or another item opened', async () => {
    const held: (() => void)[] = []
    const base = serve({
      listings: [[listingRow(), listingRow({ itemId: '2', name: 'Silver Helm', wearableCategory: 'helmet' })]],
      catalogue: [[catalogueRow()]],
      byIds: [
        { ...catalogueRow(), name: 'Golden Armor Read' },
        catalogueRow({ id: `${CONTRACT}-2`, itemId: '2', name: 'Silver Helm Read' }),
        catalogueRow({ id: `${CONTRACT}-3`, itemId: '3', name: 'Bronze Boots Read', data: { wearable: { category: 'feet', bodyShapes: [], isSmart: false } } })
      ],
      suggest: {
        items: {
          data: [
            catalogueRow(),
            catalogueRow({ id: `${CONTRACT}-2`, itemId: '2', name: 'Silver Helm' }),
            catalogueRow({ id: `${CONTRACT}-3`, itemId: '3', name: 'Bronze Boots', data: { wearable: { category: 'feet', bodyShapes: [], isSmart: false } } })
          ],
          total: 3
        },
        collections: { data: [] }
      }
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = new URL(String(input instanceof Request ? input.url : input), location.href)
        if (url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id')) await new Promise<void>((release) => held.push(release))
        return (base as unknown as typeof fetch)(input, init)
      })
    )
    const { props, rerender } = renderShop()
    await openTab('Wearables')
    await findCard()
    const field = screen.getByPlaceholderText('Search')
    const pick = async (name: string): Promise<void> => {
      await userEvent.type(field, 'e')
      const panel = await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })
      const row = await within(panel).findByRole('option', { name: new RegExp(name) })
      await waitFor(() => expect(row).not.toHaveAttribute('aria-disabled', 'true'))
      await userEvent.click(row)
    }
    // Two picks whose reads answer in the order asked: the older read lands while the newer one is pending, and the
    // newer pick stays open
    await pick('Golden Armor')
    expect(await screen.findByRole('complementary', { name: 'Golden Armor' })).toBeInTheDocument()
    await pick('Silver Helm')
    expect(await screen.findByRole('complementary', { name: 'Silver Helm' })).toBeInTheDocument()
    await waitFor(() => expect(held).toHaveLength(2))
    await act(async () => held[0]!())
    expect(screen.getByRole('complementary', { name: 'Silver Helm' })).toBeInTheDocument()
    await act(async () => held[1]!())
    expect(await screen.findByRole('complementary', { name: 'Silver Helm Read' })).toBeInTheDocument()
    // A pick whose read answers after the Shop closed: nothing is worn or opened then
    const BOOTS_URN = `urn:decentraland:matic:collections-v2:${CONTRACT}:3`
    await pick('Bronze Boots')
    await waitFor(() => expect(held).toHaveLength(3))
    rerender({ shop: { ...props.shop, open: false } })
    const previews = (props.preview as ReturnType<typeof vi.fn>).mock.calls.length
    await act(async () => held[2]!())
    expect((props.preview as ReturnType<typeof vi.fn>).mock.calls.slice(previews).some(([urns]) => Array.isArray(urns) && urns.includes(BOOTS_URN))).toBe(false)
    rerender({ shop: { ...props.shop, open: true } })
    expect(screen.queryByRole('complementary')).toBeNull()
  })

  it('keeps the newer pick when the reads answer in reverse: the newer first, then the older', async () => {
    const held: (() => void)[] = []
    const row = (n: string, name: string): Record<string, unknown> => catalogueRow({ id: `${CONTRACT}-${n}`, itemId: n, name })
    const base = serve({
      listings: [[listingRow()]],
      catalogue: [[catalogueRow()]],
      byIds: [{ ...row('4', 'Red Cape'), name: 'Red Cape Read' }, { ...row('5', 'Blue Cape'), name: 'Blue Cape Read' }],
      suggest: { items: { data: [row('4', 'Red Cape'), row('5', 'Blue Cape')], total: 2 }, collections: { data: [] } }
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = new URL(String(input instanceof Request ? input.url : input), location.href)
        if (url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id')) await new Promise<void>((release) => held.push(release))
        return (base as unknown as typeof fetch)(input, init)
      })
    )
    renderShop()
    await openTab('Wearables')
    await findCard()
    const field = screen.getByPlaceholderText('Search')
    const pick = async (name: string): Promise<void> => {
      await userEvent.type(field, 'c')
      const panel = await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })
      const option = await within(panel).findByRole('option', { name: new RegExp(name) })
      await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
      await userEvent.click(option)
    }
    await pick('Red Cape')
    await pick('Blue Cape')
    await waitFor(() => expect(held).toHaveLength(2))
    await act(async () => held[1]!())
    expect(await screen.findByRole('complementary', { name: 'Blue Cape Read' })).toBeInTheDocument()
    await act(async () => held[0]!())
    expect(screen.getByRole('complementary', { name: 'Blue Cape Read' })).toBeInTheDocument()
    expect(screen.queryByRole('complementary', { name: /Red Cape/ })).toBeNull()
  })

  it('holds BUY and ADD TO CART on a suggested item until its sale price is read', async () => {
    let release: (() => void) | null = null
    const base = serve({
      listings: [[listingRow({ itemId: '9', name: 'Other Item' })]],
      catalogue: [[catalogueRow({ id: `${CONTRACT}-9`, itemId: '9', name: 'Other Item' })]],
      byIds: [{ ...catalogueRow(), priceCredits: 250 }],
      suggest: { items: { data: [catalogueRow()], total: 1 }, collections: { data: [] } }
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = new URL(String(input instanceof Request ? input.url : input), location.href)
        if (url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id')) await new Promise<void>((done) => (release = done))
        return (base as unknown as typeof fetch)(input, init)
      })
    )
    const { props } = renderShop()
    await openTab('Wearables')
    await findCard('Other Item')
    await userEvent.type(screen.getByPlaceholderText('Search'), 'gold')
    const option = await within(await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })).findByRole('option', { name: /Golden Armor/ })
    await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
    await userEvent.click(option)
    const panel = await screen.findByRole('complementary', { name: 'Golden Armor' })
    // Tried on at once; the price it shows (the suggestion's) can't be bought until the read confirms it
    expect(props.preview).toHaveBeenLastCalledWith(expect.arrayContaining([ARMOR_URN]))
    expect(within(panel).getByRole('button', { name: 'Buy item' })).toBeDisabled()
    expect(within(panel).getByRole('button', { name: /Add to cart/ })).toBeDisabled()
    await userEvent.click(within(panel).getByRole('button', { name: 'Buy item' }))
    expect(screen.queryByRole('dialog')).toBeNull()
    await waitFor(() => expect(release).not.toBeNull())
    await act(async () => release!())
    await waitFor(() => expect(within(screen.getByRole('complementary', { name: 'Golden Armor' })).getByRole('button', { name: 'Buy item' })).toBeEnabled())
    expect(within(screen.getByRole('complementary', { name: 'Golden Armor' })).getByText('250')).toBeInTheDocument()
  })

  it('closes a suggested item whose sale price can’t be read, rather than offer a price it couldn’t confirm', async () => {
    const base = serve({
      listings: [[listingRow({ itemId: '9', name: 'Other Item' })]],
      catalogue: [[catalogueRow({ id: `${CONTRACT}-9`, itemId: '9', name: 'Other Item' })]],
      suggest: { items: { data: [catalogueRow()], total: 1 }, collections: { data: [] } }
    })
    withOutage(base, (url) => url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id'))
    renderShop()
    await openTab('Wearables')
    await findCard('Other Item')
    await userEvent.type(screen.getByPlaceholderText('Search'), 'gold')
    const option = await within(await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })).findByRole('option', { name: /Golden Armor/ })
    await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
    await userEvent.click(option)
    await waitFor(() => expect(screen.queryByRole('complementary', { name: 'Golden Armor' })).toBeNull())
  })

  it('shows the confirmed price over a copy the grid listed before it', async () => {
    let release: (() => void) | null = null
    const base = serve({
      listings: [[listingRow()]],
      catalogue: [[catalogueRow()]],
      byIds: [{ ...catalogueRow(), priceCredits: 250 }],
      suggest: { items: { data: [catalogueRow()], total: 1 }, collections: { data: [] } }
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = new URL(String(input instanceof Request ? input.url : input), location.href)
        if (url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id')) await new Promise<void>((done) => (release = done))
        return (base as unknown as typeof fetch)(input, init)
      })
    )
    renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.type(screen.getByPlaceholderText('Search'), 'gold')
    // The grid lists the item at 500 before the pick
    expect(await screen.findByText('Results for ‘gold’ (1)')).toBeInTheDocument()
    const option = await within(await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })).findByRole('option', { name: /Golden Armor/ })
    await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
    await userEvent.click(option)
    await waitFor(() => expect(release).not.toBeNull())
    await act(async () => release!())
    const panel = (): HTMLElement => screen.getByRole('complementary', { name: 'Golden Armor' })
    await waitFor(() => expect(within(panel()).getByRole('button', { name: 'Buy item' })).toBeEnabled())
    expect(within(panel()).getByText('250')).toBeInTheDocument()
    expect(within(panel()).queryByText('500')).toBeNull()
  })

  it('confirms again a later grid copy that charges otherwise, and a new pick waits for a fresh confirmation', async () => {
    let gridPrice = 500
    let readPrice = 250
    let reads = 0
    const base = serve({ listings: [[listingRow()]], suggest: { items: { data: [catalogueRow()], total: 1 }, collections: { data: [] } } })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = new URL(String(input instanceof Request ? input.url : input), location.href)
        if (url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id')) {
          reads++
          return Response.json({ data: [{ ...catalogueRow(), priceCredits: readPrice }] })
        }
        if (url.pathname.endsWith('/v3/catalog/items')) return Response.json({ data: [{ ...catalogueRow(), priceCredits: gridPrice }], total: 1 })
        return (base as unknown as typeof fetch)(input, init)
      })
    )
    const { client } = renderShop()
    await openTab('Wearables')
    await findCard()
    const field = screen.getByPlaceholderText('Search')
    await userEvent.type(field, 'gold')
    expect(await screen.findByText('Results for ‘gold’ (1)')).toBeInTheDocument()
    const pick = async (): Promise<void> => {
      const option = await within(await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })).findByRole('option', { name: /Golden Armor/ })
      await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
      await userEvent.click(option)
    }
    const panel = (): HTMLElement => screen.getByRole('complementary', { name: 'Golden Armor' })
    await pick()
    await waitFor(() => expect(within(panel()).getByRole('button', { name: 'Buy item' })).toBeEnabled())
    expect(within(panel()).getByText('250')).toBeInTheDocument()
    expect(reads).toBe(1)
    // The price really changes: the grid reads 350 later, which the strict read then confirms
    gridPrice = 350
    readPrice = 350
    await act(async () => client.invalidateQueries({ queryKey: ['shop', 'catalogue'] }))
    await waitFor(() => expect(reads).toBe(2))
    await waitFor(() => expect(within(panel()).getByText('350')).toBeInTheDocument())
    expect(within(panel()).getByRole('button', { name: 'Buy item' })).toBeEnabled()
    // Closed and picked again: a fresh read, never the earlier confirmation
    await userEvent.click(within(panel()).getByRole('button', { name: /close/i }))
    await userEvent.click(field)
    await pick()
    await waitFor(() => expect(reads).toBe(3))
    await waitFor(() => expect(within(panel()).getByRole('button', { name: 'Buy item' })).toBeEnabled())
    expect(within(panel()).getByText('350')).toBeInTheDocument()
  })

  it('confirms again, and closes, when a browse refresh loses the sale and the strict read can’t read it either', async () => {
    let saleDown = false
    const sale = { ...listingRow(), tradeId: 'trade-1', priceCredits: 250, compareAtCredits: 500 }
    const row = { ...catalogueRow(), tradeId: 'trade-1', priceCredits: 500 }
    const base = serve({ flags: { 'dapps-shop-creator-sales': true }, listings: [[listingRow()]], suggest: { items: { data: [catalogueRow()], total: 1 }, collections: { data: [] } } })
    const f = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(String(input instanceof Request ? input.url : input), location.href)
      if (url.pathname.endsWith('/v3/catalog/unified') && url.searchParams.has('items')) return saleDown ? new Response('', { status: 503 }) : Response.json({ data: [sale], total: 1 })
      if (url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id')) return Response.json({ data: [row] })
      if (url.pathname.endsWith('/v3/catalog/items')) return Response.json({ data: [row], total: 1 })
      return (base as unknown as typeof fetch)(input, init)
    })
    vi.stubGlobal('fetch', f)
    const { client } = renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.type(screen.getByPlaceholderText('Search'), 'gold')
    expect(await screen.findByText('Results for ‘gold’ (1)')).toBeInTheDocument()
    const option = await within(await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })).findByRole('option', { name: /Golden Armor/ })
    await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
    await userEvent.click(option)
    await waitFor(() => expect(within(screen.getByRole('complementary', { name: 'Golden Armor' })).getByRole('button', { name: 'Buy item' })).toBeEnabled())
    expect(within(screen.getByRole('complementary', { name: 'Golden Armor' })).getByText('250')).toBeInTheDocument()
    // The sale read goes down: the grid falls back to the list price, and the strict read can't confirm any
    saleDown = true
    const strictReads = (): number => calls(f, '/v3/catalog/items').filter((u) => u.searchParams.has('id')).length
    const before = strictReads()
    await act(async () => client.invalidateQueries({ queryKey: ['shop', 'catalogue'] }))
    await waitFor(() => expect(strictReads()).toBeGreaterThan(before))
    await waitFor(() => expect(screen.queryByRole('complementary', { name: 'Golden Armor' })).toBeNull())
  })

  it('confirms again a later copy whose sale ends at another time, even with the same amounts and trade', async () => {
    const future = Math.floor(Date.now() / 1000) + 3600
    let endsAt = future
    const row = { ...catalogueRow(), tradeId: 'trade-1', priceCredits: 500 }
    const base = serve({ flags: { 'dapps-shop-creator-sales': true }, listings: [[listingRow()]], suggest: { items: { data: [catalogueRow()], total: 1 }, collections: { data: [] } } })
    const f = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(String(input instanceof Request ? input.url : input), location.href)
      if (url.pathname.endsWith('/v3/catalog/unified') && url.searchParams.has('items'))
        return Response.json({ data: [{ ...listingRow(), tradeId: 'trade-1', priceCredits: 250, compareAtCredits: 500, saleEndsAt: endsAt }], total: 1 })
      if (url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id')) return Response.json({ data: [row] })
      if (url.pathname.endsWith('/v3/catalog/items')) return Response.json({ data: [row], total: 1 })
      return (base as unknown as typeof fetch)(input, init)
    })
    vi.stubGlobal('fetch', f)
    const { client } = renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.type(screen.getByPlaceholderText('Search'), 'gold')
    expect(await screen.findByText('Results for ‘gold’ (1)')).toBeInTheDocument()
    const option = await within(await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })).findByRole('option', { name: /Golden Armor/ })
    await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
    await userEvent.click(option)
    await waitFor(() => expect(within(screen.getByRole('complementary', { name: 'Golden Armor' })).getByRole('button', { name: 'Buy item' })).toBeEnabled())
    const strictReads = (): number => calls(f, '/v3/catalog/items').filter((u) => u.searchParams.has('id')).length
    const before = strictReads()
    // Only the sale's end moves (it has ended): same credits, compare-at and trade
    endsAt = Math.floor(Date.now() / 1000) - 60
    await act(async () => client.invalidateQueries({ queryKey: ['shop', 'catalogue'] }))
    await waitFor(() => expect(strictReads()).toBeGreaterThan(before))
  })

  it('makes a second visit of the same suggestion wait for its own read, whatever the first visit’s read answers late', async () => {
    const held: { price: number; release: () => void }[] = []
    let price = 250
    const base = serve({
      listings: [[listingRow({ itemId: '9', name: 'Other Item' })]],
      catalogue: [[catalogueRow({ id: `${CONTRACT}-9`, itemId: '9', name: 'Other Item' })]],
      suggest: { items: { data: [catalogueRow()], total: 1 }, collections: { data: [] } }
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = new URL(String(input instanceof Request ? input.url : input), location.href)
        if (url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id')) {
          const asked = price
          await new Promise<void>((release) => held.push({ price: asked, release }))
          return Response.json({ data: [{ ...catalogueRow(), priceCredits: asked }] })
        }
        return (base as unknown as typeof fetch)(input, init)
      })
    )
    renderShop()
    await openTab('Wearables')
    await findCard('Other Item')
    const field = screen.getByPlaceholderText('Search')
    await userEvent.type(field, 'gold')
    const pick = async (): Promise<void> => {
      const option = await within(await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })).findByRole('option', { name: /Golden Armor/ })
      await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
      await userEvent.click(option)
    }
    const panel = (): HTMLElement => screen.getByRole('complementary', { name: 'Golden Armor' })
    await pick()
    await waitFor(() => expect(held).toHaveLength(1))
    // Closed before its read answers; the price a new read would give is now 350
    await userEvent.click(within(panel()).getByRole('button', { name: /close/i }))
    price = 350
    await userEvent.click(field)
    await pick()
    // The second visit asked for its own read
    await waitFor(() => expect(held).toHaveLength(2))
    await act(async () => held[0]!.release())
    expect(within(panel()).getByRole('button', { name: 'Buy item' })).toBeDisabled()
    expect(within(panel()).queryByText('250')).toBeNull()
    await act(async () => held[1]!.release())
    await waitFor(() => expect(within(panel()).getByRole('button', { name: 'Buy item' })).toBeEnabled())
    expect(within(panel()).getByText('350')).toBeInTheDocument()
  })

  it('lets a closed suggestion’s late read, success or failure, change nothing on the same item opened from its card', async () => {
    for (const outcome of ['success', 'failure'] as const) {
      let release: (() => void) | null = null
      const base = serve({ listings: [[listingRow()]], suggest: { items: { data: [catalogueRow()], total: 1 }, collections: { data: [] } } })
      vi.stubGlobal(
        'fetch',
        vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
          const url = new URL(String(input instanceof Request ? input.url : input), location.href)
          if (url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id')) {
            await new Promise<void>((done) => (release = done))
            return outcome === 'success' ? Response.json({ data: [{ ...catalogueRow(), priceCredits: 250 }] }) : new Response('', { status: 503 })
          }
          if (url.pathname.endsWith('/v3/catalog/items')) return Response.json({ data: [{ ...catalogueRow(), priceCredits: 350 }], total: 1 })
          return (base as unknown as typeof fetch)(input, init)
        })
      )
      const view = renderShop()
      await openTab('Wearables')
      await findCard()
      await userEvent.type(screen.getByPlaceholderText('Search'), 'gold')
      expect(await screen.findByText('Results for ‘gold’ (1)')).toBeInTheDocument()
      const option = await within(await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })).findByRole('option', { name: /Golden Armor/ })
      await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
      await userEvent.click(option)
      await waitFor(() => expect(release).not.toBeNull())
      // Closed while its read is on its way, then opened from its card in the grid, at 350
      await userEvent.click(within(screen.getByRole('complementary', { name: 'Golden Armor' })).getByRole('button', { name: /close/i }))
      const card = (await findCard()).closest('article') as HTMLElement
      await userEvent.click(within(card).getByRole('button', { name: 'Golden Armor' }))
      const panel = (): HTMLElement => screen.getByRole('complementary', { name: 'Golden Armor' })
      expect(within(panel()).getByText('350')).toBeInTheDocument()
      await act(async () => release!())
      // The late answer belongs to no panel: still open, at 350, BUY as the card's
      expect(within(panel()).getByText('350')).toBeInTheDocument()
      expect(within(panel()).queryByText('250')).toBeNull()
      expect(within(panel()).getByRole('button', { name: 'Buy item' })).toBeEnabled()
      view.unmount()
      vi.unstubAllGlobals()
    }
  })

  it('closes a suggested item when the read answers without its network’s row', async () => {
    const ethereum = catalogueRow({ name: 'Ethereum Armor', network: 'ETHEREUM', chainId: 1 })
    for (const byIds of [[], [ethereum]]) {
      serve({
        listings: [[listingRow({ itemId: '9', name: 'Other Item' })]],
        catalogue: [[catalogueRow({ id: `${CONTRACT}-9`, itemId: '9', name: 'Other Item' })]],
        byIds,
        suggest: { items: { data: [catalogueRow()], total: 1 }, collections: { data: [] } }
      })
      const view = renderShop()
      await openTab('Wearables')
      await findCard('Other Item')
      await userEvent.type(screen.getByPlaceholderText('Search'), 'gold')
      const option = await within(await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })).findByRole('option', { name: /Golden Armor/ })
      await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
      await userEvent.click(option)
      await waitFor(() => expect(screen.queryByRole('complementary', { name: 'Golden Armor' })).toBeNull())
      view.unmount()
      vi.unstubAllGlobals()
    }
  })

  it('closes a suggested item when its running sale has to be read and can’t be', async () => {
    const base = serve({
      flags: { 'dapps-shop-creator-sales': true },
      listings: [[listingRow({ itemId: '9', name: 'Other Item' })]],
      catalogue: [[catalogueRow({ id: `${CONTRACT}-9`, itemId: '9', name: 'Other Item' })]],
      byIds: [catalogueRow({ tradeId: 'trade-1' })],
      suggest: { items: { data: [catalogueRow()], total: 1 }, collections: { data: [] } }
    })
    const f = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(String(input instanceof Request ? input.url : input), location.href)
      if (url.pathname.endsWith('/v3/catalog/unified') && url.searchParams.has('items')) return new Response('', { status: 503 })
      return (base as unknown as typeof fetch)(input, init)
    })
    vi.stubGlobal('fetch', f)
    renderShop()
    await openTab('Wearables')
    await findCard('Other Item')
    await userEvent.type(screen.getByPlaceholderText('Search'), 'gold')
    const option = await within(await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })).findByRole('option', { name: /Golden Armor/ })
    await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
    await userEvent.click(option)
    // The sale was asked for, failed, and the panel closed rather than sell at the list price
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').some((u) => u.searchParams.has('items'))).toBe(true))
    await waitFor(() => expect(screen.queryByRole('complementary', { name: 'Golden Armor' })).toBeNull())
  })

  it('keeps the other network’s twin card on TRY ON while the suggested item is on, and tries its own item on', async () => {
    const ETH_URN = 'urn:decentraland:ethereum:collections-v1:golden_armor_eth:golden_armor'
    const ethereum = catalogueRow({ name: 'Ethereum Armor', network: 'ETHEREUM', chainId: 1, urn: ETH_URN })
    serve({
      listings: [[listingRow({ itemId: '9', name: 'Other Item' })]],
      catalogue: [[ethereum]],
      byIds: [ethereum, catalogueRow()],
      suggest: { items: { data: [catalogueRow()], total: 1 }, collections: { data: [] } }
    })
    const { props } = renderShop()
    await openTab('Wearables')
    await findCard('Other Item')
    await userEvent.type(screen.getByPlaceholderText('Search'), 'armor')
    const option = await within(await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })).findByRole('option', { name: /Golden Armor/ })
    await waitFor(() => expect(option).not.toHaveAttribute('aria-disabled', 'true'))
    await userEvent.click(option)
    expect(props.preview).toHaveBeenLastCalledWith(expect.arrayContaining([ARMOR_URN]))
    const twin = (await findCard('Ethereum Armor')).closest('article') as HTMLElement
    expect(within(twin).queryByRole('button', { name: 'TAKE OFF' })).toBeNull()
    await userEvent.click(within(twin).getByRole('button', { name: 'TRY ON' }))
    expect(props.preview).toHaveBeenLastCalledWith(expect.arrayContaining([ETH_URN]))
  })

  it('shows rows left from an earlier text disabled until the current text answers', async () => {
    let answer: (() => void) | null = null
    const base = serve({
      listings: [[listingRow()]],
      catalogue: [[catalogueRow()]],
      suggest: { items: { data: [catalogueRow()], total: 1 }, collections: { data: [] } }
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = new URL(String(input instanceof Request ? input.url : input), location.href)
        if (url.pathname.endsWith('/v3/catalog/suggest') && url.searchParams.get('search') === 'goldx') await new Promise<void>((release) => (answer = release))
        return (base as unknown as typeof fetch)(input, init)
      })
    )
    renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.type(screen.getByPlaceholderText('Search'), 'gold')
    const panel = await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })
    await waitFor(() => expect(within(panel).getByRole('option', { name: /Golden Armor/ })).not.toHaveAttribute('aria-disabled', 'true'))
    await userEvent.type(screen.getByPlaceholderText('Search'), 'x')
    // While "goldx" is read, the "gold" row stays, disabled, and the arrows can't mark it
    expect(within(panel).getByRole('option', { name: /Golden Armor/ })).toHaveAttribute('aria-disabled', 'true')
    await userEvent.keyboard('{ArrowDown}')
    expect(screen.getByPlaceholderText('Search')).not.toHaveAttribute('aria-activedescendant')
    await waitFor(() => expect(answer).not.toBeNull())
    await act(async () => answer!())
    await waitFor(() => expect(within(panel).getByRole('option', { name: /Golden Armor/ })).not.toHaveAttribute('aria-disabled', 'true'))
  })

  it('says when no suggestion matches', async () => {
    serve({ listings: [[listingRow()]], catalogue: [[catalogueRow()]], suggest: { items: { data: [], total: 0 }, collections: { data: [] } } })
    renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.type(screen.getByPlaceholderText('Search'), 'zzz')
    expect(await screen.findByText('No results for ‘zzz’', {}, { timeout: 3000 })).toBeInTheDocument()
  })

  it('offers Retry when the suggestions can’t be read, and asks again', async () => {
    const f = serve({ listings: [[listingRow()]], catalogue: [[catalogueRow()]] })
    renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.type(screen.getByPlaceholderText('Search'), 'zzz')
    const panel = await screen.findByRole('listbox', { name: 'Search suggestions' }, { timeout: 3000 })
    expect(await within(panel).findByText(/Couldn’t load suggestions/)).toBeInTheDocument()
    const asked = calls(f, '/v3/catalog/suggest').length
    await userEvent.click(within(panel).getByRole('button', { name: 'Retry' }))
    await waitFor(() => expect(calls(f, '/v3/catalog/suggest').length).toBeGreaterThan(asked))
  })

  it('tracks one filter and search for the same criteria across reopen and tab changes', async () => {
    const track = vi.spyOn(commerce, 'trackShop')
    const f = serve({ listings: [[listingRow()]], catalogue: [[catalogueRow()]] })
    const { props, rerender } = renderShop()
    await findCard()
    const setOpen = (open: boolean): void => rerender({ shop: { ...props.shop, open } })
    await userEvent.click(screen.getByRole('button', { name: 'Sort by: Newest' }))
    await userEvent.click(screen.getByText('Cheapest'))
    await waitFor(() => expect(track).toHaveBeenCalledWith('Shop Applied Filter', expect.objectContaining({ result_count: 1 })))
    setOpen(false)
    setOpen(true)
    await findCard()

    fireEvent.change(screen.getByPlaceholderText('Search'), { target: { value: 'armor' } })
    await screen.findByText('Results for ‘armor’ (1)')
    setOpen(false)
    setOpen(true)
    await screen.findByText('Results for ‘armor’ (1)')
    await openTab('Emotes')
    await waitFor(() => expect(calls(f, '/v3/catalog/items').at(-1)?.searchParams.get('category')).toBe('emote'))
    await screen.findByText('Results for ‘armor’ (1)')
    expect(track.mock.calls.filter(([name]) => name === 'Shop Searched' || name === 'Shop Applied Filter').map(([name]) => name))
      .toEqual(['Shop Applied Filter', 'Shop Searched'])
  })

  it('does not track the default filter reset when leaving and returning to Wearables', async () => {
    const track = vi.spyOn(commerce, 'trackShop')
    const f = serve({ listings: [[listingRow()]] })
    renderShop()
    await findCard()
    await userEvent.click(screen.getByRole('button', { name: 'Sort by: Newest' }))
    await userEvent.click(screen.getByText('Cheapest'))
    await waitFor(() => expect(track).toHaveBeenCalledWith('Shop Applied Filter', expect.objectContaining({ result_count: 1 })))

    await openTab('All')
    await openTab('Wearables')
    await findCard()
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').at(-1)?.searchParams.get('sortBy')).toBe('newest'))
    expect(track.mock.calls.filter(([name]) => name === 'Shop Applied Filter')).toHaveLength(1)
  })

  it('offers to explore every wearable when a narrowed list is empty', async () => {
    serve({ listings: [[listingRow()], []] })
    renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.click(screen.getByRole('button', { name: 'Feet' }))
    expect(await screen.findByText('No matches found', {}, { timeout: 5000 })).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'EXPLORE WEARABLES' }))
    expect(await findCard()).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'All' })).toHaveAttribute('aria-pressed', 'true')
  })

  it('says nothing is on sale when the whole list is empty', async () => {
    serve({ listings: [[]] })
    renderShop()
    await openTab('Wearables')
    expect(await screen.findByText('Nothing on sale right now', {}, { timeout: 5000 })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'EXPLORE WEARABLES' })).toBeNull()
  })

  it('says nothing is on sale, with nowhere wider to explore, when "On sale" is picked by hand over an empty feed', async () => {
    serve({ listings: [[]] })
    renderShop()
    await openTab('Wearables')
    await userEvent.click(screen.getByRole('button', { name: 'Filters' }))
    await userEvent.click(screen.getByRole('radio', { name: 'On sale' }))
    expect(await screen.findByText('Nothing on sale right now', {}, { timeout: 5000 })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'EXPLORE WEARABLES' })).toBeNull()
  })

  it('reads every status from the catalogue when "All" is picked', async () => {
    const f = serve({ listings: [[listingRow()]], catalogue: [[catalogueRow()]] })
    renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.click(screen.getByRole('button', { name: 'Filters' }))
    await userEvent.click(screen.getByRole('radio', { name: 'All' }))
    await waitFor(() => expect(calls(f, '/v3/catalog/items').at(-1)?.searchParams.get('category')).toBe('wearable'))
    expect(calls(f, '/v3/catalog/items').at(-1)!.searchParams.get('isOnSale')).toBeNull()
  })

  it('shows the error and retries', async () => {
    serve({ listings: ['down', [listingRow()]] })
    renderShop()
    await openTab('Wearables')
    expect(await screen.findByText("Couldn't load the Shop", {}, { timeout: 5000 })).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Retry' }))
    expect(await findCard()).toBeInTheDocument()
  })

  it('opens the panel of a selected item, with its stock, description and what it hides, and tries it on', async () => {
    serve({ listings: [[listingRow()]], entity: { description: 'No flesh, just bones!', hides: ['eyebrows', 'tiara'] } })
    const { props } = renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.click(screen.getByRole('button', { name: 'Golden Armor' }))
    const panel = screen.getByRole('complementary', { name: 'Golden Armor' })
    expect(within(panel).getByText('35/1000').parentElement).toHaveTextContent(/^epic 35\/1000$/i)
    expect(await within(panel).findByText('No flesh, just bones!')).toBeInTheDocument()
    expect(within(panel).getByText('tiara')).toBeInTheDocument()
    expect(within(panel).getByRole('button', { name: /buy item/i })).toBeInTheDocument()
    expect(props.preview).toHaveBeenLastCalledWith([BODY, 'urn:jeans', ARMOR_URN])
    await userEvent.click(within(panel).getByRole('button', { name: 'Close item' }))
    expect(screen.queryByRole('complementary', { name: 'Golden Armor' })).toBeNull()
    expect(props.preview).toHaveBeenLastCalledWith(null)
  })

  it('sends what is not for sale here to the web Shop, after asking', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    serve({ catalogue: [[catalogueRow({ isOnSale: false, price: '0', priceCredits: 0 })]] })
    renderShop()
    await openTab('Wearables')
    await userEvent.click(screen.getByRole('button', { name: 'Filters' }))
    await userEvent.click(screen.getByRole('radio', { name: 'Not for sale' }))
    await userEvent.click(within(await cardOf()).getByRole('button', { name: /view/i }))
    const dialog = await screen.findByRole('dialog', {}, { timeout: 5000 })
    expect(within(dialog).getByText('You will be redirected to the web Shop')).toBeInTheDocument()
    await userEvent.click(within(dialog).getByRole('button', { name: 'CONTINUE' }))
    expect(open).toHaveBeenCalledWith(expect.stringContaining(`/shop/item/${CONTRACT}/1`), '_blank', 'noopener')
  })

  it("draws a card that isn't for sale with the large flap, its status beside the tags and a VIEW that fits beside TAKE OFF", async () => {
    serve({ catalogue: [[catalogueRow({ isOnSale: false, price: '0', priceCredits: 0 })]] })
    renderShop()
    await openTab('Wearables')
    await userEvent.click(screen.getByRole('button', { name: 'Filters' }))
    await userEvent.click(screen.getByRole('radio', { name: 'Not for sale' }))
    const card = await cardOf()
    expect(card).toHaveAttribute('data-flap', 'large')
    expect(within(card).getByText('Not for sale').closest('[data-price-status]')).not.toBeNull()
    // the item card's VIEW goes without the external mark, so it shares the 155px row with TAKE OFF
    const view = within(card).getByRole('button', { name: /view/i })
    expect(view).toHaveTextContent(/^VIEW$/)
    expect(view.children).toHaveLength(0)
  })

  it('keeps an amount price as an amount, on the large-flap card', async () => {
    serve({ listings: [[listingRow()]] })
    renderShop()
    await openTab('Wearables')
    const card = await cardOf()
    expect(card).toHaveAttribute('data-flap', 'large')
    expect(card.querySelector('[data-price-status]')).toBeNull()
  })

  it('frames the whole avatar when it opens', () => {
    serve({})
    const { props } = renderShop()
    expect(props.focus).toHaveBeenCalledWith('body')
  })

  it('tries an item on over the current look and takes it off again, then restores the look on close', async () => {
    serve({ listings: [[listingRow()]] })
    const { props, rerender } = renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.click(screen.getByRole('button', { name: 'TRY ON' }))
    expect(props.preview).toHaveBeenLastCalledWith([BODY, 'urn:jeans', ARMOR_URN])
    await userEvent.click(screen.getByRole('button', { name: 'TAKE OFF' }))
    expect(props.preview).toHaveBeenLastCalledWith(null)
    await userEvent.click(screen.getByRole('button', { name: 'TRY ON' }))
    rerender({ shop: { open: false, toggle: vi.fn() } })
    expect(props.preview).toHaveBeenLastCalledWith(null)
  })

  it('takes off what would hide the tried item, so it shows on the avatar', async () => {
    const JOGGERS_URN = `urn:decentraland:matic:collections-v2:${CONTRACT}:5`
    serve({ listings: [[listingRow({ itemId: '5', name: 'Chrome Joggers', wearableCategory: 'lower_body' })]] })
    // a one-piece swimsuit that hides the legs, over the jeans
    const look = [...LOOK, { urn: 'urn:swimsuit', category: 'upper_body', hides: ['lower_body', 'hands'] }] as Wearable[]
    const { props } = renderShop({ equipped: look.filter((w) => w.urn !== 'urn:old-shirt') })
    await openTab('Wearables')
    await findCard('Chrome Joggers')
    await userEvent.click(screen.getByRole('button', { name: 'TRY ON' }))
    expect(props.preview).toHaveBeenLastCalledWith([BODY, JOGGERS_URN])
  })

  it('keeps one card selected: trying another item on picks it and leaves the other', async () => {
    serve({ listings: [[listingRow({ itemId: '2', category: 'emote', wearableCategory: null, name: 'Moonwalk' }), listingRow({ itemId: '3', category: 'emote', wearableCategory: null, name: 'Robot' })]] })
    const { props } = renderShop()
    await openTab('Emotes')
    await findCard('Moonwalk')
    await userEvent.click(screen.getByRole('button', { name: 'Moonwalk' }))
    expect(screen.getByRole('complementary', { name: 'Moonwalk' })).toBeInTheDocument()
    const robot = screen.getByRole('button', { name: 'Robot' }).closest('article') as HTMLElement
    await userEvent.click(within(robot).getByRole('button', { name: 'TRY ON' }))
    expect(screen.getByRole('complementary', { name: 'Robot' })).toBeInTheDocument()
    expect(props.emote).toHaveBeenLastCalledWith(`urn:decentraland:matic:collections-v2:${CONTRACT}:3`)
    expect(screen.getByRole('button', { name: 'Moonwalk' })).toHaveAttribute('aria-pressed', 'false')
    expect(screen.getByRole('button', { name: 'Robot' })).toHaveAttribute('aria-pressed', 'true')
  })

  it('takes off every worn item that hides the tried category, when two do', async () => {
    const PANTS_URN = `urn:decentraland:matic:collections-v2:${CONTRACT}:7`
    serve({ listings: [[listingRow({ itemId: '7', name: 'Cargo Pants', wearableCategory: 'lower_body' })]] })
    // a skin and a long coat both hide the legs
    const look = [
      { urn: BODY, category: 'body_shape' },
      { urn: 'urn:coat', category: 'upper_body', hides: ['lower_body'] },
      { urn: 'urn:skin', category: 'skin', hides: ['lower_body', 'upper_body', 'feet'] },
      { urn: 'urn:old-pants', category: 'lower_body' },
      { urn: 'urn:hat', category: 'hat' }
    ] as Wearable[]
    const { props } = renderShop({ equipped: look })
    await openTab('Wearables')
    await findCard('Cargo Pants')
    await userEvent.click(screen.getByRole('button', { name: 'TRY ON' }))
    expect(props.preview).toHaveBeenLastCalledWith([BODY, 'urn:hat', PANTS_URN])
  })

  it('keeps a hider on when the Backpack forces the tried category to show, and takes it off when it does not', async () => {
    const HAIR_URN = `urn:decentraland:matic:collections-v2:${CONTRACT}:6`
    serve({ listings: [[listingRow({ itemId: '6', name: 'Blue Hair', wearableCategory: 'hair' })]] })
    const look = [{ urn: BODY, category: 'body_shape' }, { urn: 'urn:hat', category: 'hat', hides: ['hair'] }, { urn: 'urn:old-hair', category: 'hair' }] as Wearable[]
    const forced = renderShop({ equipped: look, forceRender: ['hair'] })
    await openTab('Wearables')
    await findCard('Blue Hair')
    await userEvent.click(screen.getByRole('button', { name: 'TRY ON' }))
    // Hair forced to show: the hat doesn't hide it, so it stays on
    expect(forced.props.preview).toHaveBeenLastCalledWith([BODY, 'urn:hat', HAIR_URN])
    forced.unmount()
    const plain = renderShop({ equipped: look })
    await openTab('Wearables')
    await findCard('Blue Hair')
    await userEvent.click(screen.getByRole('button', { name: 'TRY ON' }))
    expect(plain.props.preview).toHaveBeenLastCalledWith([BODY, HAIR_URN])
  })

  it('rings only the open card in a mixed row: a wearable tried on stays on, unpressed, when an emote is tried after it', async () => {
    serve({ listings: [[listingRow(), listingRow({ itemId: '2', category: 'emote', wearableCategory: null, name: 'Moonwalk' })]], trending: [] })
    const { props } = renderShop()
    await openTab('All')
    const armor = (await findCard()).closest('article') as HTMLElement
    await userEvent.click(within(armor).getByRole('button', { name: 'TRY ON' }))
    const moonwalk = (await findCard('Moonwalk')).closest('article') as HTMLElement
    await userEvent.click(within(moonwalk).getByRole('button', { name: 'TRY ON' }))
    expect(props.emote).toHaveBeenLastCalledWith(`urn:decentraland:matic:collections-v2:${CONTRACT}:2`)
    expect(within(armor).getByRole('button', { name: 'Golden Armor' })).toHaveAttribute('aria-pressed', 'false')
    expect(within(moonwalk).getByRole('button', { name: 'Moonwalk' })).toHaveAttribute('aria-pressed', 'true')
    // the wearable is still on: its action still takes it off
    expect(within(armor).getByRole('button', { name: 'TAKE OFF' })).toBeInTheDocument()
  })

  it('waits for the look before trying anything on', async () => {
    serve({ listings: [[listingRow()]] })
    const { props } = renderShop({ equipped: [] })
    await openTab('Wearables')
    await findCard()
    expect(screen.getByRole('button', { name: 'TRY ON' })).toBeDisabled()
    expect(props.preview).not.toHaveBeenCalled()
  })

  it('offers no try-on for an item without a Polygon collection URN', async () => {
    serve({ listings: [[listingRow({ chainId: 1, network: 'ETHEREUM' })]] })
    renderShop()
    await openTab('Wearables')
    await findCard()
    expect(screen.queryByRole('button', { name: 'TRY ON' })).toBeNull()
  })

  it("marks a MANA price with its network's MANA mark, on the card and in the open item", async () => {
    const marks = (root: Element): string[] => [...root.querySelectorAll('[data-network]')].map((mark) => mark.getAttribute('data-network')!)
    // an Ethereum wearable, priced in MANA at checkout, and a Polygon resale priced in MANA
    serve({
      listings: [
        [
          listingRow({ chainId: 1, network: 'ETHEREUM' }),
          listingRow({ itemId: '2', name: 'Silver Armor', listingType: 'secondary', tokenId: '7', tradeId: 'trade-7', priceCredits: 0, manaWei: '2000000000000000000' })
        ]
      ]
    })
    renderShop()
    await openTab('Wearables')
    await findCard()
    await findCard('Silver Armor')
    const card = (name: string): Element => screen.getByRole('button', { name }).closest('article')!
    expect(marks(card('Golden Armor'))).toEqual(['ethereum'])
    expect(marks(card('Silver Armor'))).toEqual(['polygon'])

    await userEvent.click(screen.getByRole('button', { name: 'Golden Armor' }))
    expect(marks(screen.getByRole('complementary', { name: 'Golden Armor' }))).toEqual(['ethereum'])
    await userEvent.click(screen.getByRole('button', { name: 'Silver Armor' }))
    expect(marks(screen.getByRole('complementary', { name: 'Silver Armor' }))).toEqual(['polygon'])
  })

  it('leaves the preview avatar alone when nothing was tried on, and restores it on unmount when something was', async () => {
    serve({ listings: [[listingRow()]] })
    const first = renderShop()
    await openTab('Wearables')
    await findCard()
    first.rerender({ shop: { open: false, toggle: vi.fn() } })
    expect(first.props.preview).not.toHaveBeenCalled()
    first.unmount()
    serve({ listings: [[listingRow()]] })
    const second = renderShop()
    await openTab('Wearables')
    await findCard()
    await userEvent.click(screen.getByRole('button', { name: 'TRY ON' }))
    second.unmount()
    expect(second.props.preview).toHaveBeenLastCalledWith(null)
  })

  it('browses emotes by their own categories', async () => {
    const f = serve({ listings: [[listingRow({ category: 'emote', wearableCategory: null, name: 'Moonwalk' })]] })
    renderShop()
    await openTab('Emotes')
    expect(await findCard('Moonwalk')).toBeInTheDocument()
    expect(calls(f, '/v3/catalog/unified').at(-1)!.searchParams.get('category')).toBe('emote')
    await userEvent.click(screen.getByRole('button', { name: 'Dance' }))
    // The listings feed takes an emote's category as the web Shop sends it there, as its wearableCategory.
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').at(-1)!.searchParams.get('wearableCategory')).toBe('dance'))
  })

  it("doesn't show one kind's cards while the other kind loads", async () => {
    const f = serve({ listings: [[listingRow()]] })
    const served = f.getMockImplementation() as (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>
    // The emotes never answer: the wearables must not stand in for them meanwhile.
    f.mockImplementation(async (input: RequestInfo | URL, init?: RequestInit) =>
      new URL(String(input), location.href).searchParams.get('category') === 'emote' ? new Promise<Response>(() => {}) : served(input, init)
    )
    renderShop()
    await findCard()
    await openTab('Emotes')
    expect(screen.queryByText('Golden Armor')).not.toBeInTheDocument()
    expect(screen.getByRole('status', { name: 'Loading the catalogue' })).toBeInTheDocument()
  })

  it('keeps emotes to browse and open, without trying them on, where no engine draws the avatar', async () => {
    serve({ listings: [[listingRow({ category: 'emote', wearableCategory: null, name: 'Moonwalk' })]] })
    const { props } = renderShop({ noEngine: true })
    await openTab('Emotes')
    await findCard('Moonwalk')
    expect(screen.queryByRole('button', { name: 'TRY ON' })).not.toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Moonwalk' }))
    expect(screen.getByRole('complementary', { name: 'Moonwalk' })).toBeInTheDocument()
    expect(props.emote).not.toHaveBeenCalled()
    expect(screen.queryByRole('button', { name: 'STOP EMOTE' })).not.toBeInTheDocument()
  })

  it('keeps the open tab as it is when it is clicked again', async () => {
    const f = serve({ listings: [[listingRow()]] })
    renderShop()
    await findCard()
    await userEvent.click(screen.getByRole('button', { name: 'Feet' }))
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').at(-1)!.searchParams.get('wearableCategory')).toBe('feet'))
    const before = calls(f, '/v3/catalog/unified').length
    await openTab('Wearables')
    expect(screen.getByRole('button', { name: 'Feet' })).toHaveAttribute('aria-pressed', 'true')
    expect(calls(f, '/v3/catalog/unified').length).toBe(before)
  })

  it('waits for the creator-sales answer before reading the listings', async () => {
    const f = serve({ listings: [[listingRow()]] })
    const served = f.getMockImplementation() as (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>
    let answer: () => void = () => {}
    f.mockImplementation(async (input: RequestInfo | URL, init?: RequestInit) => {
      if (String(input).endsWith('/dapps.json')) {
        await new Promise<void>((r) => (answer = r))
        return Response.json({ flags: {} })
      }
      return served(input, init)
    })
    renderShop()
    await new Promise((r) => setTimeout(r, 50))
    expect(calls(f, '/v3/catalog/unified')).toHaveLength(0)
    expect(screen.getByRole('status', { name: 'Loading the catalogue' })).toBeInTheDocument()
    answer()
    expect(await findCard()).toBeInTheDocument()
    expect(calls(f, '/v3/catalog/unified')).toHaveLength(1)
  })

  it('plays a tried-on emote on the avatar, and STOP EMOTE stops it', async () => {
    serve({ listings: [[listingRow({ category: 'emote', wearableCategory: null, name: 'Moonwalk' })]] })
    // Tried on by default, wherever an engine draws the avatar.
    const { props } = renderShop({ equipped: [] })
    await openTab('Emotes')
    await findCard('Moonwalk')
    // An emote plays over any look, so it doesn't wait for the equipped one.
    await userEvent.click(screen.getByRole('button', { name: 'TRY ON' }))
    expect(props.emote).toHaveBeenLastCalledWith(ARMOR_URN)
    expect(props.preview).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('button', { name: 'STOP EMOTE' }))
    expect(props.emote).toHaveBeenLastCalledWith(null)
    expect(screen.queryByRole('button', { name: 'STOP EMOTE' })).not.toBeInTheDocument()
  })

  it('stops the emote when the Shop closes', async () => {
    serve({ listings: [[listingRow({ category: 'emote', wearableCategory: null, name: 'Moonwalk' })]] })
    const { props, rerender } = renderShop()
    await openTab('Emotes')
    await findCard('Moonwalk')
    await userEvent.click(screen.getByRole('button', { name: 'TRY ON' }))
    expect(props.emote).toHaveBeenLastCalledWith(ARMOR_URN)
    rerender({ shop: { open: false, toggle: vi.fn() } })
    expect(props.emote).toHaveBeenLastCalledWith(null)
  })

  it('turns the avatar as it is dragged and zooms it with the wheel, and has no hold on it without an engine', async () => {
    serve({})
    const { props, unmount } = renderShop()
    // The surface over the engine's avatar window (the page lets the pointer through everywhere else there).
    const surface = document.querySelector('[class*="surface"]') as HTMLElement
    expect(surface).not.toBeNull()
    fireEvent.pointerDown(surface, { pointerId: 1, button: 0, clientX: 100 })
    fireEvent.pointerMove(surface, { pointerId: 1, clientX: 120 })
    // Turned the way the pointer went.
    const rotate = props.rotate as ReturnType<typeof vi.fn>
    await waitFor(() => expect(rotate).toHaveBeenCalled())
    expect(rotate.mock.calls[0]![0]).toBeLessThan(0)
    fireEvent.wheel(surface, { deltaY: -200 })
    await waitFor(() => expect(props.zoom).toHaveBeenCalled())
    expect((props.zoom as ReturnType<typeof vi.fn>).mock.calls.at(-1)![0]).toBeGreaterThan(1)
    const turned = rotate.mock.calls.reduce((total, [d]) => total + (d as number), 0)
    unmount()
    // Closed, the next page to show the preview starts at its own facing and framing.
    expect(props.zoom).toHaveBeenLastCalledWith(1, 0.5)
    expect(rotate.mock.calls.at(-1)![0]).toBeCloseTo(-turned)
    renderShop({ noEngine: true })
    expect(document.querySelector('[class*="surface"]')).toBeNull()
  })

  it('tells the engine where its stage image is drawn, and takes it back on close', () => {
    serve({})
    const { props, rerender } = renderShop()
    // jsdom lays nothing out: the image's 1920×1080 at scale 1, on the page's foot (at 0 here). The avatar framed as the
    // catalogue draws it, on the Shop's own stage.
    expect(props.stage).toHaveBeenLastCalledWith({ x: 0, y: -1080, width: 1920, height: 1080 }, 'catalog', undefined)
    rerender({ shop: { open: false, toggle: vi.fn() } })
    expect(props.stage).toHaveBeenLastCalledWith(null)
  })

  it('sends no stage without an engine to draw it', () => {
    serve({})
    const { props } = renderShop({ noEngine: true })
    expect(props.stage).not.toHaveBeenCalled()
  })

  it('opens as a modal over the lobby: its own close, and no menu bar', async () => {
    serve({})
    const toggle = vi.fn()
    const props: InWorldShopProps = {
      shop: { open: true, toggle },
      profile: fakeProfileState(),
      onNavigate: vi.fn(),
      setEngineViewport: vi.fn(),
      equipped: LOOK,
      preview: vi.fn(),
      focus: vi.fn(),
      stage: vi.fn(),
      nametag: vi.fn(),
      emote: vi.fn(),
      rotate: vi.fn(),
      zoom: vi.fn(),
      modal: true
    }
    render(
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
        <SessionProvider value={fakeSession()}>
          <InWorldShop {...props} />
        </SessionProvider>
      </QueryClientProvider>
    )
    const dialog = screen.getByRole('dialog', { name: 'Shop' })
    expect(within(dialog).getByRole('heading', { level: 1, name: 'Shop' })).toBeInTheDocument()
    expect(screen.queryAllByRole('navigation').filter((n) => n.getAttribute('aria-label') !== 'Pages')).toHaveLength(0)
    await userEvent.click(within(dialog).getByRole('button', { name: 'Close' }))
    expect(toggle).toHaveBeenCalledOnce()
  })

  it('keeps its backdrop whole in the modal until the engine has drawn the avatar, then opens the avatar\'s window', () => {
    serve({})
    const props: InWorldShopProps = {
      shop: { open: true, toggle: vi.fn() },
      profile: fakeProfileState(),
      onNavigate: vi.fn(),
      setEngineViewport: vi.fn(),
      equipped: LOOK,
      preview: vi.fn(),
      focus: vi.fn(),
      stage: vi.fn(),
      nametag: vi.fn(),
      emote: vi.fn(),
      rotate: vi.fn(),
      zoom: vi.fn(),
      modal: true,
      previewReady: false
    }
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const session = fakeSession()
    const view = (ready: boolean): React.JSX.Element => (
      <QueryClientProvider client={client}>
        <SessionProvider value={session}>
          <InWorldShop {...props} previewReady={ready} />
        </SessionProvider>
      </QueryClientProvider>
    )
    const { container, rerender } = render(view(false))
    const backdrop = (): Element => container.ownerDocument.querySelector('[role="dialog"][aria-label="Shop"] [aria-hidden="true"][class*="backdrop"]')!
    expect(backdrop().className).not.toMatch(/cutout/)
    rerender(view(true))
    expect(backdrop().className).toMatch(/cutout/)
  })

  it('opens from the menu, right after Places', () => {
    serve({})
    renderShop()
    const nav = screen.getAllByRole('navigation').find((n) => n.getAttribute('aria-label') !== 'Pages')!
    const labels = within(nav).getAllByRole('button').map((b) => b.textContent?.replace(/\s*\[.*\]$/, ''))
    expect(labels).toEqual(['Events', 'Places', 'Shop', 'Communities', 'Map', 'Backpack', 'Gallery', 'Settings'])
  })
})

describe('in-world shop opened on an item', () => {
  const MOONWALK_URN = `urn:decentraland:matic:collections-v2:${CONTRACT}:2`
  const moonwalk = (): Record<string, unknown> => catalogueRow({ id: `${CONTRACT}-2`, itemId: '2', name: 'Moonwalk', category: 'emote', data: { emote: { category: 'dance' } } })
  const asked = (urn: string, kind: 'wearable' | 'emote' = 'wearable') => ({ open: true, toggle: vi.fn(), item: { urn, kind } })

  it('opens on Wearables with the asked wearable’s panel beside it, tried on over the look', async () => {
    const f = serve({ byIds: [catalogueRow()], trending: [] })
    const { props } = renderShop({ shop: asked(ARMOR_URN) })
    expect(await screen.findByRole('complementary', { name: 'Golden Armor' }, { timeout: 5000 })).toBeInTheDocument()
    expect(screen.getByRole('tab', { name: 'Wearables', selected: true })).toBeInTheDocument()
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').at(-1)?.searchParams.get('category')).toBe('wearable'))
    // the shirt it replaces comes off, the rest of the look stays
    expect(props.preview).toHaveBeenLastCalledWith([BODY, 'urn:jeans', ARMOR_URN])
  })

  it('opens on Emotes and plays an asked emote on the avatar', async () => {
    const f = serve({ byIds: [moonwalk()], trending: [] })
    const { props } = renderShop({ shop: asked(MOONWALK_URN, 'emote') })
    expect(await screen.findByRole('complementary', { name: 'Moonwalk' }, { timeout: 5000 })).toBeInTheDocument()
    expect(screen.getByRole('tab', { name: 'Emotes', selected: true })).toBeInTheDocument()
    await waitFor(() => expect(calls(f, '/v3/catalog/unified').at(-1)?.searchParams.get('category')).toBe('emote'))
    expect(props.emote).toHaveBeenCalledWith(MOONWALK_URN)
  })

  it('waits for the look before it opens a wearable, so the try-on never dresses a bare avatar', async () => {
    serve({ byIds: [catalogueRow()], trending: [] })
    const shop = asked(ARMOR_URN)
    const { props, rerender } = renderShop({ shop, equipped: [] })
    await new Promise((r) => setTimeout(r, 100))
    expect(screen.queryByRole('complementary', { name: 'Golden Armor' })).toBeNull()
    rerender({ shop, equipped: LOOK as Wearable[] })
    expect(await screen.findByRole('complementary', { name: 'Golden Armor' }, { timeout: 5000 })).toBeInTheDocument()
    expect(props.preview).toHaveBeenLastCalledWith([BODY, 'urn:jeans', ARMOR_URN])
  })

  it('drops an ask still waiting for the look when the Shop closes', async () => {
    serve({ byIds: [catalogueRow()], trending: [] })
    const shop = asked(ARMOR_URN)
    const { props, rerender } = renderShop({ shop, equipped: [] })
    await new Promise((r) => setTimeout(r, 100))
    rerender({ shop: { open: false, toggle: vi.fn(), item: null }, equipped: LOOK as Wearable[] })
    await new Promise((r) => setTimeout(r, 100))
    // opened again from its own button: nothing asked, so nothing opens on its own
    rerender({ shop: { open: true, toggle: vi.fn(), item: null }, equipped: LOOK as Wearable[] })
    await new Promise((r) => setTimeout(r, 150))
    expect(screen.queryByRole('complementary', { name: 'Golden Armor' })).toBeNull()
    expect(props.preview).not.toHaveBeenCalledWith([BODY, 'urn:jeans', ARMOR_URN])
  })

  it("opens the asked urn's own network row when the contract names another item on Ethereum", async () => {
    // the catalogue lists the Ethereum item at the same address and ID first
    serve({ byIds: [catalogueRow({ name: 'Ethereum Armor', network: 'ETHEREUM', chainId: 1 }), catalogueRow()], trending: [] })
    renderShop({ shop: asked(ARMOR_URN) })
    expect(await screen.findByRole('complementary', { name: 'Golden Armor' }, { timeout: 5000 })).toBeInTheDocument()
    expect(screen.queryByRole('complementary', { name: 'Ethereum Armor' })).toBeNull()
  })

  it('stays on its home when the catalogue lists only the other network’s item', async () => {
    serve({ byIds: [catalogueRow({ name: 'Ethereum Armor', network: 'ETHEREUM', chainId: 1 })], trending: [] })
    const { props } = renderShop({ shop: asked(ARMOR_URN) })
    await new Promise((r) => setTimeout(r, 150))
    expect(screen.queryByRole('complementary')).toBeNull()
    expect(props.preview).not.toHaveBeenCalled()
  })

  it('gives up an ask still waiting for the look once the player goes elsewhere', async () => {
    serve({ byIds: [catalogueRow()], trending: [], catalogue: [] })
    const shop = asked(ARMOR_URN)
    const { props, rerender } = renderShop({ shop, equipped: [] })
    await new Promise((r) => setTimeout(r, 100))
    await openTab('Emotes')
    rerender({ shop, equipped: LOOK as Wearable[] })
    await new Promise((r) => setTimeout(r, 150))
    expect(screen.queryByRole('complementary', { name: 'Golden Armor' })).toBeNull()
    expect(props.preview).not.toHaveBeenCalledWith([BODY, 'urn:jeans', ARMOR_URN])
  })

  it('gives up an ask still being read once the player tries something on from a card', async () => {
    let release: () => void = () => {}
    const BOOTS_URN = `urn:decentraland:matic:collections-v2:${CONTRACT}:3`
    const f = serve({ byIds: [catalogueRow()], listings: [[listingRow({ itemId: '3', name: 'Neon Boots', wearableCategory: 'feet' })]], trending: [] })
    const served = f.getMockImplementation() as (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>
    f.mockImplementation(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(String(input), location.href)
      if (url.pathname.endsWith('/v3/catalog/items') && url.searchParams.has('id')) await new Promise<void>((r) => (release = r))
      return served(input, init)
    })
    const { props } = renderShop({ shop: asked(ARMOR_URN) })
    const card = await cardOf('Neon Boots')
    await userEvent.click(within(card).getByRole('button', { name: 'TRY ON' }))
    expect(props.preview).toHaveBeenLastCalledWith([BODY, 'urn:old-shirt', 'urn:jeans', BOOTS_URN])
    release()
    await new Promise((r) => setTimeout(r, 150))
    expect(props.preview).not.toHaveBeenCalledWith([BODY, 'urn:jeans', ARMOR_URN])
    expect(screen.queryByRole('complementary', { name: 'Golden Armor' })).toBeNull()
  })

  it('gives up an ask still waiting for the look once the player types a search', async () => {
    serve({ byIds: [catalogueRow()], trending: [], catalogue: [] })
    const shop = asked(ARMOR_URN)
    const { props, rerender } = renderShop({ shop, equipped: [] })
    await new Promise((r) => setTimeout(r, 100))
    fireEvent.change(screen.getByPlaceholderText('Search'), { target: { value: 'boots' } })
    await waitFor(() => expect(screen.getByRole('tab', { name: 'Wearables', selected: true })).toBeInTheDocument(), { timeout: 3000 })
    rerender({ shop, equipped: LOOK as Wearable[] })
    await new Promise((r) => setTimeout(r, 150))
    expect(screen.queryByRole('complementary', { name: 'Golden Armor' })).toBeNull()
    expect(props.preview).not.toHaveBeenCalledWith([BODY, 'urn:jeans', ARMOR_URN])
  })

  it('stays on its home for an item the catalogue does not list, and says so', async () => {
    const notice = vi.spyOn(hudDesign, 'showToast')
    serve({ byIds: [], trending: [] })
    const { props } = renderShop({ shop: asked(ARMOR_URN) })
    await waitFor(() => expect(notice).toHaveBeenCalledWith("This item couldn't be found in the Shop.", { tone: 'error' }))
    expect(screen.queryByRole('complementary')).toBeNull()
    expect(props.preview).not.toHaveBeenCalled()
  })

  it('opens a wearable without the try-on when the look never comes', async () => {
    serve({ byIds: [catalogueRow()], trending: [] })
    const { props } = renderShop({ shop: asked(ARMOR_URN), equipped: [] })
    await new Promise((r) => setTimeout(r, 1000))
    expect(screen.queryByRole('complementary', { name: 'Golden Armor' })).toBeNull()
    expect(await screen.findByRole('complementary', { name: 'Golden Armor' }, { timeout: 5000 })).toBeInTheDocument()
    expect(props.preview).not.toHaveBeenCalled()
  })

  it('takes the same item asked again after the Shop closed', async () => {
    serve({ byIds: [catalogueRow()], trending: [] })
    const { rerender } = renderShop({ shop: asked(ARMOR_URN) })
    expect(await screen.findByRole('complementary', { name: 'Golden Armor' }, { timeout: 5000 })).toBeInTheDocument()
    rerender({ shop: { open: false, toggle: vi.fn(), item: null } })
    expect(screen.queryByRole('complementary', { name: 'Golden Armor' })).toBeNull()
    rerender({ shop: asked(ARMOR_URN) })
    expect(await screen.findByRole('complementary', { name: 'Golden Armor' }, { timeout: 5000 })).toBeInTheDocument()
  })
})
