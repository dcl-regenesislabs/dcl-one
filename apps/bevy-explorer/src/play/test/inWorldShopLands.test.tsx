// The in-world Shop's Lands: the LAND on sale (the web Shop's LAND browse), shown with the Marketplace's rollout to a
// web3 player, each card offering its page on the web Shop, where LAND is bought in MANA.
import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import InWorldShop, { type InWorldShopProps } from '@dcl/one-ui/apps/shop/InWorldShop'
import { webTokenUrl } from '@dcl/one-ui/apps/shop/itemLinks'
import { primeRemoteFlags } from '@dcl/one-ui/apps/shop/remote-flags'
import { PopupHost, resetPopups } from '@hud/design'
import type { Profile } from '@explorer-core/engine/protocol'
import { fakeProfileState } from '@hud/test/harness'

const ME: Profile = { address: '0x00000000000000000000000000000000000ab47f', name: 'Mojito', hasClaimedName: true, isGuest: false }
const LAND = '0xf87e31492faf9a91b02ee0deaad50d51d56d5d4d'
const OWNER = '0x3333333333333333333333333333333333333333'
const MARKETPLACE_ON = { 'dapps-shop-marketplace-features': true }

// A row of /v1/nfts: a parcel on sale.
const parcelRow = (over: { x?: number; y?: number; price?: string; tokenId?: string } = {}): Record<string, unknown> => {
  const x = over.x ?? 23
  const y = over.y ?? -14
  const tokenId = over.tokenId ?? '42'
  return {
    nft: {
      activeOrderId: 'order-1',
      category: 'parcel',
      chainId: 1,
      contractAddress: LAND,
      createdAt: 0,
      data: { parcel: { x: String(x), y: String(y), description: null, estate: null } },
      id: `${LAND}-${tokenId}`,
      image: `https://api.decentraland.org/v2/parcels/${x}/${y}/map.png`,
      issuedId: null,
      itemId: null,
      name: 'Parcel',
      network: 'ETHEREUM',
      openRentalId: null,
      owner: OWNER,
      tokenId,
      soldAt: 0,
      updatedAt: 0,
      url: ''
    },
    order: { id: 'order-1', marketplaceAddress: '', contractAddress: LAND, tokenId, owner: OWNER, buyer: null, price: over.price ?? '12500000000000000000000', status: 'open', expiresAt: 0, createdAt: 0, updatedAt: 0, network: 'ETHEREUM', chainId: 1, issuedId: null, tradeId: null },
    rental: null
  }
}

// A row of /v1/nfts: an estate on sale, named as its owner named it (or not at all).
const estateRow = (over: { name: string; size?: number; tokenId: string }): Record<string, unknown> => {
  const row = parcelRow({ tokenId: over.tokenId })
  const size = over.size ?? 2
  const parcels = Array.from({ length: size }, (_, i) => ({ x: i, y: 0 }))
  return { ...row, nft: { ...(row.nft as object), category: 'estate', name: over.name, data: { estate: { size, description: null, parcels } }, image: `https://api.decentraland.org/v2/estates/${over.tokenId}/map.png` } }
}

/** The flags file and the LAND browse (/v1/nfts, by page with `pages`; failing while `down`); anything else answers empty or 404. */
function serve({
  flags,
  lands = [parcelRow()],
  pages,
  down
}: {
  flags?: Record<string, boolean>
  lands?: Record<string, unknown>[]
  pages?: (skip: number) => { data: Record<string, unknown>[]; total: number }
  down?: () => boolean
}): ReturnType<typeof vi.fn> {
  const f = vi.fn(async (input: RequestInfo | URL) => {
    const url = new URL(String(input instanceof Request ? input.url : input), location.href)
    const path = url.pathname
    if (path.endsWith('/dapps.json') && flags != null) return Response.json({ flags })
    if (path.endsWith('/v1/nfts') && down?.()) return new Response('', { status: 500 })
    if (path.endsWith('/v1/nfts')) return Response.json(pages ? pages(Number(url.searchParams.get('skip') ?? 0)) : { data: lands, total: lands.length })
    if (path.endsWith('/v3/catalog/unified') || path.endsWith('/v3/catalog/items')) return Response.json({ data: [], total: 0 })
    return new Response('', { status: 404 })
  })
  vi.stubGlobal('fetch', f)
  return f
}

function renderShop(over: Partial<InWorldShopProps> = {}): { client: QueryClient } {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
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
  render(
    <QueryClientProvider client={client}>
      <InWorldShop {...props} />
      <PopupHost />
    </QueryClientProvider>
  )
  return { client }
}

const openLands = async (): Promise<void> => userEvent.click(await screen.findByRole('tab', { name: 'Lands' }, { timeout: 5000 }))

// jsdom has no element scrolling, which the home's rails use.
const scrollTo = HTMLElement.prototype.scrollTo
beforeEach(() => {
  HTMLElement.prototype.scrollTo = function (): void {}
})
afterEach(() => {
  HTMLElement.prototype.scrollTo = scrollTo
  primeRemoteFlags(null)
  resetPopups()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('in-world shop lands', () => {
  it('has no Lands without the Marketplace', async () => {
    const f = serve({})
    renderShop()
    expect(await screen.findByRole('tab', { name: 'Favourites' })).toBeInTheDocument()
    expect(screen.queryByRole('tab', { name: 'Lands' })).toBeNull()
    expect(f.mock.calls.some(([input]) => String(input).includes('/v1/nfts'))).toBe(false)
  })

  it('lists the LAND on sale with its map, coordinates, owner and MANA price, and no rarity tag', async () => {
    const f = serve({ flags: MARKETPLACE_ON })
    renderShop()
    await openLands()
    const card = (await screen.findByText('Parcel 23,-14', {}, { timeout: 5000 })).closest('[data-rarity]') as HTMLElement
    expect(within(card).getByText('12,500')).toBeInTheDocument()
    expect(within(card).getByText(/0x3333/)).toBeInTheDocument()
    expect(within(card).queryByText(/^base$/i)).toBeNull()
    // Through the serving node's map mirror (web-core's nodeMapImage), as the web Shop's LAND cards draw it.
    const src = card.querySelector('img')?.getAttribute('src') ?? ''
    expect(src).toMatch(/\/api\/v2\/parcels\/23\/-14\/map\.png$/)
    expect(src).not.toContain('api.decentraland.org')
    const nfts = f.mock.calls.map(([input]) => new URL(String(input), location.href)).find((u) => u.pathname.endsWith('/v1/nfts'))!
    expect(Object.fromEntries(nfts.searchParams)).toMatchObject({ isLand: 'true', isOnSale: 'true', sortBy: 'recently_listed', first: '24', skip: '0' })
  })

  it('searches the LAND on sale from the Shop\'s search, and has its own Filters but no Sort, which is the catalogue\'s', async () => {
    const f = serve({
      flags: MARKETPLACE_ON,
      pages: () => ({ data: [], total: 0 })
    })
    renderShop()
    await openLands()
    expect(await screen.findByText('No LAND on sale right now', {}, { timeout: 5000 })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Filters' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /^Sort by/ })).toBeNull()
    await userEvent.type(screen.getByPlaceholderText('Search LAND'), 'Genesis')
    // the LAND browse is asked again with the search, and the section stays Lands
    await waitFor(() => {
      const searched = f.mock.calls.map(([input]) => new URL(String(input), location.href)).filter((u) => u.pathname.endsWith('/v1/nfts') && u.searchParams.get('search') === 'genesis')
      expect(searched.length).toBeGreaterThan(0)
    })
    expect(screen.getByRole('tab', { name: 'Lands' })).toHaveAttribute('aria-selected', 'true')
    expect(await screen.findByText('No LAND on sale matches “genesis”')).toBeInTheDocument()
  })

  it('filters the LAND by the web browse\'s own filters, each change asking again from the first page', async () => {
    const f = serve({ flags: MARKETPLACE_ON })
    renderShop()
    await openLands()
    await screen.findByText('Parcel 23,-14', {}, { timeout: 5000 })
    const lastAsk = (): URLSearchParams => {
      const asks = f.mock.calls.map(([input]) => new URL(String(input instanceof Request ? input.url : input), location.href)).filter((u) => u.pathname.endsWith('/v1/nfts'))
      return asks[asks.length - 1]!.searchParams
    }
    await userEvent.click(screen.getByRole('button', { name: 'Filters' }))
    const menu = screen.getByRole('dialog', { name: 'Filters' })
    // the web browse's Land type and Status, not the catalogue's rarities
    expect(within(menu).queryByText('Rarity')).toBeNull()
    expect(within(menu).getByRole('radio', { name: 'On Sale' })).toHaveAttribute('aria-checked', 'true')

    expect(lastAsk().get('sortBy')).toBe('recently_listed')
    await userEvent.click(within(menu).getByRole('checkbox', { name: 'Estates' }))
    await waitFor(() => expect(lastAsk().get('category')).toBe('estate'))
    expect(lastAsk().get('isLand')).toBeNull()
    expect(lastAsk().get('skip')).toBe('0')

    await userEvent.click(within(menu).getByRole('checkbox', { name: 'Adjacent to road' }))
    await waitFor(() => expect(lastAsk().get('adjacentToRoad')).toBe('true'))

    await userEvent.click(within(menu).getByRole('checkbox', { name: 'Near a plaza' }))
    await waitFor(() => expect(lastAsk().get('maxDistanceToPlaza')).toBe('10'))
    expect(lastAsk().get('minDistanceToPlaza')).toBe('1')
    expect(within(menu).getByRole('group', { name: 'Distance from a plaza (parcels)' })).toBeInTheDocument()

    const min = within(menu).getByRole('textbox', { name: 'Minimum price' })
    await userEvent.type(min, '1500{Enter}')
    await waitFor(() => expect(lastAsk().get('minPrice')).not.toBeNull())

    // For Rent has no price (the index's bounds read the sale order, not the daily rate): the typed minimum is not sent
    await userEvent.click(within(menu).getByRole('radio', { name: 'For Rent' }))
    expect(within(menu).queryByRole('textbox', { name: 'Minimum price' })).toBeNull()
    await waitFor(() => expect(lastAsk().get('isOnRent')).toBe('true'))
    expect(lastAsk().get('minPrice')).toBeNull()
    // each status's own first order, as the web browse's
    expect(lastAsk().get('sortBy')).toBe('rental_listing_date')
    // the hidden price is dropped, not kept for later: back on On Sale it is not reapplied
    // (that page is the one read before the minimum was typed, answered from the cache: no new read to inspect)
    await userEvent.click(within(menu).getByRole('radio', { name: 'On Sale' }))
    expect(within(menu).getByRole('textbox', { name: 'Minimum price' })).toHaveValue('')
    const asks = (): URLSearchParams[] => f.mock.calls.map(([input]) => new URL(String(input instanceof Request ? input.url : input), location.href)).filter((u) => u.pathname.endsWith('/v1/nfts')).map((u) => u.searchParams)
    const before = asks().length
    // Not for Sale has no price at all either, and asks for LAND with no open order
    await userEvent.click(within(menu).getByRole('radio', { name: 'Not for Sale' }))
    expect(within(menu).queryByRole('textbox', { name: 'Minimum price' })).toBeNull()
    await waitFor(() => expect(lastAsk().get('isOnSale')).toBe('false'))
    expect(lastAsk().get('minPrice')).toBeNull()
    expect(lastAsk().get('sortBy')).toBe('newest')
    // no read since On Sale carried the dropped minimum
    expect(asks().slice(before).some((q) => q.get('minPrice') != null)).toBe(false)

    // Parcels alone have no estate size to pick
    expect(within(menu).getByText('Estate size (parcels)')).toBeInTheDocument()
    await userEvent.click(within(menu).getByRole('checkbox', { name: 'Parcels' }))
    expect(within(menu).queryByText('Estate size (parcels)')).toBeNull()
    await waitFor(() => expect(lastAsk().get('category')).toBe('parcel'))
  })

  it('keeps a typed estate size range from inverting: a minimum past the maximum clears it', async () => {
    const f = serve({ flags: MARKETPLACE_ON })
    renderShop()
    await openLands()
    await screen.findByText('Parcel 23,-14', {}, { timeout: 5000 })
    const lastAsk = (): URLSearchParams => {
      const asks = f.mock.calls.map(([input]) => new URL(String(input instanceof Request ? input.url : input), location.href)).filter((u) => u.pathname.endsWith('/v1/nfts'))
      return asks[asks.length - 1]!.searchParams
    }
    await userEvent.click(screen.getByRole('button', { name: 'Filters' }))
    const menu = screen.getByRole('dialog', { name: 'Filters' })
    await userEvent.type(within(menu).getByRole('textbox', { name: 'Maximum estate size' }), '4{Enter}')
    await waitFor(() => expect(lastAsk().get('maxEstateSize')).toBe('4'))
    await userEvent.type(within(menu).getByRole('textbox', { name: 'Minimum estate size' }), '9{Enter}')
    await waitFor(() => expect(lastAsk().get('minEstateSize')).toBe('9'))
    expect(lastAsk().get('maxEstateSize')).toBeNull()
    expect(within(menu).getByRole('textbox', { name: 'Maximum estate size' })).toHaveValue('')
  })

  it('applies a bound still being typed when a press outside closes the popover', async () => {
    const f = serve({ flags: MARKETPLACE_ON })
    renderShop()
    await openLands()
    await screen.findByText('Parcel 23,-14', {}, { timeout: 5000 })
    await userEvent.click(screen.getByRole('button', { name: 'Filters' }))
    await userEvent.type(within(screen.getByRole('dialog', { name: 'Filters' })).getByRole('textbox', { name: 'Maximum price' }), '314')
    await userEvent.click(screen.getByPlaceholderText('Search LAND'))
    expect(screen.queryByRole('dialog', { name: 'Filters' })).toBeNull()
    await waitFor(() => {
      const asks = f.mock.calls.map(([input]) => new URL(String(input instanceof Request ? input.url : input), location.href)).filter((u) => u.pathname.endsWith('/v1/nfts'))
      expect(asks.at(-1)!.searchParams.get('maxPrice')).not.toBeNull()
    })
  })

  it('shows no sale price on the LAND listed For Rent', async () => {
    serve({ flags: MARKETPLACE_ON, lands: [parcelRow({ price: '12500000000000000000000' })] })
    renderShop()
    await openLands()
    const card = (await screen.findByText('Parcel 23,-14', {}, { timeout: 5000 })).closest('article') as HTMLElement
    expect(within(card).getByText('12,500')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Filters' }))
    await userEvent.click(within(screen.getByRole('dialog', { name: 'Filters' })).getByRole('radio', { name: 'For Rent' }))
    await waitFor(() => expect(within(screen.getByText('Parcel 23,-14').closest('article') as HTMLElement).queryByText('12,500')).toBeNull())
  })

  it('says the filters, not the market, left the list empty, a search included', async () => {
    serve({ flags: MARKETPLACE_ON, pages: () => ({ data: [], total: 0 }) })
    renderShop()
    await openLands()
    expect(await screen.findByText('No LAND on sale right now', {}, { timeout: 5000 })).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Filters' }))
    await userEvent.click(within(screen.getByRole('dialog', { name: 'Filters' })).getByRole('radio', { name: 'For Rent' }))
    expect(await screen.findByText('No LAND matches these filters')).toBeInTheDocument()
    await userEvent.type(screen.getByPlaceholderText('Search LAND'), 'Genesis')
    expect(await screen.findByText('No LAND matches “genesis” with these filters')).toBeInTheDocument()
  })

  it('keeps a section the player picks while a search typed in Lands is still on its way', async () => {
    serve({ flags: MARKETPLACE_ON, pages: () => ({ data: [], total: 0 }) })
    renderShop()
    await openLands()
    expect(await screen.findByText('No LAND on sale right now', {}, { timeout: 5000 })).toBeInTheDocument()
    await userEvent.type(screen.getByPlaceholderText('Search LAND'), 'gen')
    // All, before the search's debounce runs out: the search typed in Lands takes nobody anywhere once it lands
    await userEvent.click(screen.getByRole('tab', { name: 'All' }))
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 600))
    })
    expect(screen.getByRole('tab', { name: 'All' })).toHaveAttribute('aria-selected', 'true')
  })

  it('sends a LAND to its page on the web Shop once the player agrees to leave', async () => {
    serve({ flags: MARKETPLACE_ON })
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    renderShop()
    await openLands()
    await userEvent.click(await screen.findByRole('button', { name: 'Parcel 23,-14' }, { timeout: 5000 }))
    const dialog = await screen.findByRole('dialog')
    expect(within(dialog).getByText('You’ll Be Redirected to Your Browser')).toBeInTheDocument()
    expect(within(dialog).getByText('LAND purchases require MANA and can only be completed in the web Shop.')).toBeInTheDocument()
    await userEvent.click(within(dialog).getByRole('button', { name: 'CONTINUE' }))
    expect(open).toHaveBeenCalledWith(webTokenUrl(LAND, '42'), '_blank', 'noopener')
    expect(webTokenUrl(LAND, '42')).toMatch(new RegExp(`/shop/token/${LAND}/42\\?utm_source=`))
  })

  it('stays put when the player cancels', async () => {
    serve({ flags: MARKETPLACE_ON })
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    renderShop()
    await openLands()
    await userEvent.click(await screen.findByRole('button', { name: 'Parcel 23,-14' }, { timeout: 5000 }))
    await userEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'CANCEL' }))
    expect(open).not.toHaveBeenCalled()
  })

  it('JUMP IN takes the player to the LAND, an estate to its first parcel, and closes the Shop behind them', async () => {
    serve({ flags: MARKETPLACE_ON, lands: [parcelRow(), estateRow({ name: 'Genesis Plaza', size: 2, tokenId: '7' })] })
    const jumpIn = vi.fn(() => 'sent' as const)
    const toggle = vi.fn()
    renderShop({ jumpIn, shop: { open: true, toggle } })
    await openLands()
    const parcel = (await screen.findByText('Parcel 23,-14', {}, { timeout: 5000 })).closest('[data-rarity]') as HTMLElement
    await userEvent.click(within(parcel).getByRole('button', { name: 'JUMP IN' }))
    expect(jumpIn).toHaveBeenLastCalledWith(23, -14)
    expect(toggle).toHaveBeenCalledTimes(1)
    const estate = screen.getByText('Genesis Plaza').closest('[data-rarity]') as HTMLElement
    await userEvent.click(within(estate).getByRole('button', { name: 'JUMP IN' }))
    expect(jumpIn).toHaveBeenLastCalledWith(0, 0)
  })

  it('leaves the Shop to the lobby when the lobby takes the jump, and open when the jump is refused', async () => {
    serve({ flags: MARKETPLACE_ON })
    const jumpIn = vi.fn<(x: number, y: number) => 'sent' | 'lobby' | 'refused'>(() => 'lobby')
    const toggle = vi.fn()
    renderShop({ jumpIn, shop: { open: true, toggle } })
    await openLands()
    const card = (await screen.findByText('Parcel 23,-14', {}, { timeout: 5000 })).closest('[data-rarity]') as HTMLElement
    await userEvent.click(within(card).getByRole('button', { name: 'JUMP IN' }))
    jumpIn.mockReturnValue('refused')
    await userEvent.click(within(card).getByRole('button', { name: 'JUMP IN' }))
    expect(jumpIn).toHaveBeenCalledTimes(2)
    expect(toggle).not.toHaveBeenCalled()
  })

  it('offers no JUMP IN without a way to travel, and BUY asks before leaving for the LAND\'s page', async () => {
    serve({ flags: MARKETPLACE_ON })
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    renderShop()
    await openLands()
    const card = (await screen.findByText('Parcel 23,-14', {}, { timeout: 5000 })).closest('[data-rarity]') as HTMLElement
    expect(within(card).queryByRole('button', { name: 'JUMP IN' })).toBeNull()
    await userEvent.click(within(card).getByRole('button', { name: 'BUY' }))
    const dialog = await screen.findByRole('dialog')
    expect(within(dialog).getByText('LAND purchases require MANA and can only be completed in the web Shop.')).toBeInTheDocument()
    await userEvent.click(within(dialog).getByRole('button', { name: 'CONTINUE' }))
    expect(open).toHaveBeenCalledWith(webTokenUrl(LAND, '42'), '_blank', 'noopener')
  })

  it('asks in the Explorer modal, which a click inside keeps and a click outside dismisses', async () => {
    serve({ flags: MARKETPLACE_ON })
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    renderShop()
    await openLands()
    await userEvent.click(await screen.findByRole('button', { name: 'Parcel 23,-14' }, { timeout: 5000 }))
    const dialog = await screen.findByRole('dialog', { name: 'You’ll Be Redirected to Your Browser' })
    expect(within(dialog).getByRole('heading', { name: 'You’ll Be Redirected to Your Browser' })).toBeInTheDocument()
    // No close button: the design's two-button modal has none
    expect(within(dialog).queryByRole('button', { name: 'Close' })).toBeNull()
    await userEvent.click(within(dialog).getByText('LAND purchases require MANA and can only be completed in the web Shop.'))
    expect(screen.getByRole('dialog', { name: 'You’ll Be Redirected to Your Browser' })).toBeInTheDocument()
    // The popup layer's scrim, around the card
    await userEvent.click(dialog.parentElement!.parentElement!)
    await waitFor(() => expect(screen.queryByRole('dialog', { name: 'You’ll Be Redirected to Your Browser' })).toBeNull())
    expect(open).not.toHaveBeenCalled()
  })

  it('offers no JUMP IN on an estate with no parcels listed', async () => {
    serve({ flags: MARKETPLACE_ON, lands: [estateRow({ name: 'Empty Estate', size: 0, tokenId: '11' })] })
    renderShop({ jumpIn: vi.fn(() => 'sent' as const) })
    await openLands()
    const card = (await screen.findByText('Empty Estate', {}, { timeout: 5000 })).closest('[data-rarity]') as HTMLElement
    expect(within(card).queryByRole('button', { name: 'JUMP IN' })).toBeNull()
    expect(within(card).getByRole('button', { name: 'BUY' })).toBeInTheDocument()
  })

  it('offers VIEW in place of BUY on a LAND with no open order', async () => {
    serve({ flags: MARKETPLACE_ON, lands: [{ ...parcelRow(), order: null }] })
    renderShop()
    await openLands()
    const card = (await screen.findByText('Parcel 23,-14', {}, { timeout: 5000 })).closest('[data-rarity]') as HTMLElement
    expect(within(card).queryByRole('button', { name: 'BUY' })).toBeNull()
    expect(within(card).getByRole('button', { name: 'VIEW' })).toBeInTheDocument()
  })

  it('goes back to the last page there is when the one opened has sold out meanwhile', async () => {
    // 25 on sale when the pager was drawn; one sells before page two is read.
    let sold = false
    const page = (n: number) => Array.from({ length: n }, (_, i) => parcelRow({ x: i, y: 0, tokenId: String(i + 1) }))
    serve({
      flags: MARKETPLACE_ON,
      pages: (skip) => {
        if (skip === 0) return { data: page(24), total: sold ? 24 : 25 }
        sold = true
        return { data: [], total: 24 }
      }
    })
    renderShop()
    await openLands()
    expect(await screen.findByText('Parcel 0,0', {}, { timeout: 5000 })).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: /next/i }))
    // Page two answers empty with 24 left: back on page one, its LAND shown, not an empty grid.
    expect(await screen.findByText('Parcel 23,0', {}, { timeout: 5000 })).toBeInTheDocument()
    expect(screen.getAllByText(/^Parcel \d+,0$/)).toHaveLength(24)
    expect(screen.queryByRole('button', { name: /next/i })).toBeNull()
  })

  it('draws no avatar beside the LAND, and the avatar again on another section, framed as the catalogue frames it', async () => {
    serve({ flags: MARKETPLACE_ON })
    const setEngineViewport = vi.fn()
    const stage = vi.fn()
    renderShop({ setEngineViewport, stage })
    const avatarReports = (): unknown[][] => setEngineViewport.mock.calls.filter(([region]) => region === 'avatarPreview')
    const avatarRegion = (): unknown => avatarReports().at(-1)?.[1]
    await screen.findByRole('tab', { name: 'Lands' }, { timeout: 5000 })
    expect(avatarRegion()).not.toBeNull()
    await openLands()
    expect(await screen.findByText('Parcel 23,-14', {}, { timeout: 5000 })).toBeInTheDocument()
    // The engine's avatar region is cleared: it draws no avatar over the LAND, and the backdrop has no stage for one.
    expect(avatarRegion()).toBeNull()
    expect(document.querySelector('[class*="landBackdrop"]')).not.toBeNull()
    await userEvent.click(screen.getByRole('tab', { name: 'Wearables' }))
    expect(avatarRegion()).not.toBeNull()
    expect(document.querySelector('[class*="landBackdrop"]')).toBeNull()
    // The engine framed what is under the Shop meanwhile: the catalogue's stage is told again, after the window is back.
    const reopened = setEngineViewport.mock.invocationCallOrder[setEngineViewport.mock.calls.lastIndexOf(avatarReports().at(-1)!)]!
    const restaged = stage.mock.invocationCallOrder.filter((order) => order > reopened)
    expect(restaged.length).toBeGreaterThan(0)
    expect(stage.mock.calls.at(-1)?.[1]).toBe('catalog')
  })

  it('says when no LAND is on sale', async () => {
    serve({ flags: MARKETPLACE_ON, lands: [] })
    renderShop()
    await openLands()
    expect(await screen.findByText('No LAND on sale right now', {}, { timeout: 5000 })).toBeInTheDocument()
  })

  it('names an estate as its owner named it, and an unnamed one by its size', async () => {
    serve({
      flags: MARKETPLACE_ON,
      lands: [
        estateRow({ name: 'Genesis Plaza', tokenId: '7' }),
        estateRow({ name: '', size: 3, tokenId: '8' }),
        // A name of spaces alone is no name.
        estateRow({ name: '   ', size: 1, tokenId: '9' }),
        // An estate emptied of its parcels: no size to tell.
        estateRow({ name: '', size: 0, tokenId: '10' })
      ]
    })
    renderShop()
    await openLands()
    expect(await screen.findByText('Genesis Plaza', {}, { timeout: 5000 })).toBeInTheDocument()
    expect(screen.getByText('Estate (3 parcels)')).toBeInTheDocument()
    expect(screen.getByText('Estate (1 parcel)')).toBeInTheDocument()
    expect(screen.getByText('Estate')).toBeInTheDocument()
  })

  it('shows no price for a LAND with no open order, and Polygon MANA for one listed on Polygon', async () => {
    const polygon = parcelRow({ x: 1, y: 2, tokenId: '2', price: '3000000000000000000000' })
    serve({
      flags: MARKETPLACE_ON,
      lands: [
        { ...parcelRow({ tokenId: '1' }), order: null },
        { ...polygon, nft: { ...(polygon.nft as object), network: 'MATIC', chainId: 137 } }
      ]
    })
    renderShop()
    await openLands()
    const unpriced = (await screen.findByText('Parcel 23,-14', {}, { timeout: 5000 })).closest('[data-rarity]') as HTMLElement
    expect(unpriced.querySelector('[data-network]')).toBeNull()
    expect(within(unpriced).queryByText('12,500')).toBeNull()
    // one with no open sale order is only viewed on the web Shop, not bought there
    await userEvent.click(screen.getByRole('button', { name: 'Parcel 23,-14' }))
    const dialog = await screen.findByRole('dialog')
    expect(within(dialog).getByText('This LAND opens on its page in the web Shop.')).toBeInTheDocument()
    expect(within(dialog).queryByText(/LAND purchases require MANA/)).toBeNull()
    await userEvent.click(within(dialog).getByRole('button', { name: /cancel/i }))
    const onPolygon = screen.getByText('Parcel 1,2').closest('[data-rarity]') as HTMLElement
    expect(within(onPolygon).getByText('3,000')).toBeInTheDocument()
    expect(onPolygon.querySelector('[data-network]')?.getAttribute('data-network')).toBe('polygon')
  })

  it('offers Retry when the LAND can’t be read, and lists it once a read answers', async () => {
    let down = true
    serve({ flags: MARKETPLACE_ON, down: () => down })
    renderShop()
    await openLands()
    expect(await screen.findByText("Couldn't load the LAND on sale", {}, { timeout: 5000 })).toBeInTheDocument()
    down = false
    await userEvent.click(screen.getByRole('button', { name: 'Retry' }))
    expect(await screen.findByText('Parcel 23,-14', {}, { timeout: 5000 })).toBeInTheDocument()
  })

  it('goes back to the Shop home when the Marketplace goes away while Lands is open', async () => {
    serve({ flags: MARKETPLACE_ON })
    const { client } = renderShop()
    await openLands()
    await screen.findByText('Parcel 23,-14', {}, { timeout: 5000 })
    // The rollout read again, the Marketplace's flag off now.
    act(() => client.setQueryData(['featureFlags', 'dapps'], {}))
    await waitFor(() => expect(screen.queryByRole('tab', { name: 'Lands' })).toBeNull())
    expect(screen.getByRole('tab', { name: 'All' })).toHaveAttribute('aria-selected', 'true')
    expect(screen.queryByText('Parcel 23,-14')).toBeNull()
  })
})
