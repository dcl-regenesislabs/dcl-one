// The in-world Shop's cart on the page, in the web shell: ADD TO CART, its toast and the header's badge,
// the cart popover, CHECKOUT asking the shell to buy the cart (the shell, faked here, owns the dialog), and
// what a purchase takes out of the cart.
import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { act, cleanup, render, renderHook, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'

const shell = vi.hoisted(() => ({
  handlers: new Map<string, (message: Record<string, unknown>) => void>(),
  request: vi.fn()
}))
vi.mock('@explorer-core/lib/shell', () => ({
  inShell: true,
  postToShell: vi.fn(),
  shellRequest: (method: string, params?: unknown) => shell.request(method, params),
  onShellMessage: (type: string, handler: (message: Record<string, unknown>) => void) => {
    shell.handlers.set(type, handler)
    return () => shell.handlers.delete(type)
  }
}))

import InWorldShop, { type InWorldShopProps } from '@dcl/one-ui/apps/shop/InWorldShop'
import { inWorldCart } from '@dcl/one-ui/apps/shop/cartStore'
import { beginCartReconcile, confirmCartReconcile, editCartReconcile, useCartReconciliations } from '@dcl/one-ui/apps/shop/purchaseQuery'
import { primeRemoteFlags } from '@dcl/one-ui/apps/shop/remote-flags'
import { dispatchCancelLayer } from '@explorer-core/lib/cancelLayers'
import { pending } from '@explorer-core/lib/analytics'
import { LEGACY_SHOP_BUSY_MESSAGE, SHOP_EVENT, shopBusy } from '@dcl/one-ui/apps/shop/shopProtocol'
import { openItemPurchase, type SceneShell } from '@dcl/one-ui/apps/shop/scenePurchase'
import type { Wearable } from '@explorer-core/engine/protocol'
import { fakeProfileState } from '@hud/test/harness'
import { PopupHost, resetPopups, ToastHost } from '@hud/design'

const CONTRACT = '0x1111111111111111111111111111111111111111'
const CREATOR = '0x2222222222222222222222222222222222222222'
const BUYER = '0x3333333333333333333333333333333333333333'

const row = {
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
  data: { wearable: { category: 'upper_body', bodyShapes: [], isSmart: false } }
}

/** `row` as the listings feed lists it (what is on sale: the catalogue's default), read from `row` on every answer. */
const listing = (): Record<string, unknown> => ({
  tradeId: null,
  listingType: 'primary',
  source: 'native',
  acquisition: 'store',
  contractAddress: row.contractAddress,
  itemId: row.itemId,
  tokenId: null,
  name: row.name,
  thumbnail: row.thumbnail,
  rarity: row.rarity,
  category: row.category,
  wearableCategory: row.data.wearable.category,
  creator: row.creator,
  priceCredits: row.priceCredits,
  manaWei: null,
  available: row.available,
  network: row.network,
  chainId: row.chainId
})

/**
 * The catalogue (the Golden Armor, or the rows given), and the home's outfits when given. `sale` lays a creator's sale on
 * the listing, with creator sales on.
 */
function serveCatalogue(outfits: unknown[] = [], items: Record<string, unknown>[] = [row], sale?: Record<string, unknown>): void {
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL) => {
      const url = new URL(String(input instanceof Request ? input.url : input), location.href)
      if (url.pathname.endsWith('/dapps.json') && sale != null) return Response.json({ flags: { 'dapps-shop-creator-sales': true } })
      if (url.pathname.endsWith('/v3/catalog/items')) return Response.json({ data: items, total: items.length })
      if (url.pathname.endsWith('/v3/catalog/unified')) return Response.json({ data: [{ ...listing(), ...sale }], total: 1 })
      if (url.pathname.endsWith('/v1/outfits')) return Response.json({ outfits })
      return new Response('', { status: 404 })
    })
  )
}

function answerShell(capabilities: Record<string, unknown> = { v: 1, buyer: BUYER, wallet: 'managed', credits: true }): void {
  shell.request.mockImplementation(async (method: string) => {
    if (method === 'shop.capabilities') return capabilities
    if (method === 'shop.balance') return { v: 1, credits: 7000 }
    if (method === 'shop.buy') return { v: 1, operation: 'op', state: 'reviewing', items: [{ contract: CONTRACT, itemId: '1', quantity: 1 }] }
    if (method === 'shop.status') return []
    throw new Error(`unexpected ${method}`)
  })
}

const LOOK = [{ urn: 'urn:decentraland:off-chain:base-avatars:BaseMale', category: 'body_shape' }] as Wearable[]

function renderShop(): InWorldShopProps {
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
    zoom: vi.fn()
  }
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <InWorldShop {...props} />
      <PopupHost />
      <ToastHost />
    </QueryClientProvider>
  )
  return props
}

/** Opens the item's panel and presses ADD TO CART `times` times. */
async function addFromPanel(times = 1): Promise<void> {
  await userEvent.click(await screen.findByRole('button', { name: 'Golden Armor' }, { timeout: 5000 }))
  const add = await screen.findByRole('button', { name: 'Add to cart' })
  await waitFor(() => expect(add).toBeEnabled())
  for (let i = 0; i < times; i++) await userEvent.click(add)
}

const cartButton = (): HTMLElement => screen.getByRole('button', { name: /^Cart/ })

// jsdom has no element scrolling, which the home's rails use.
const scrollTo = HTMLElement.prototype.scrollTo
beforeEach(() => {
  HTMLElement.prototype.scrollTo = function (): void {}
})
afterEach(async () => {
  HTMLElement.prototype.scrollTo = scrollTo
  resetPopups()
  primeRemoteFlags(null)
  shell.request.mockReset()
  shell.handlers.clear()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
  for (const line of [...inWorldCart.getSnapshot()]) await inWorldCart.remove(line)
  localStorage.clear()
})

describe('the in-world Shop’s cart', () => {
  it('keeps the item on ADD TO CART, says so, and counts it on the cart button', async () => {
    serveCatalogue()
    answerShell()
    renderShop()
    // The live region is there before the toast is, so it is announced as it lands in it.
    const region = await screen.findByText((_, el) => el?.getAttribute('aria-live') === 'polite' && el.getAttribute('role') === 'status')
    await addFromPanel()
    expect(await within(region).findByText('1 Item Added to Cart')).toBeInTheDocument()
    await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 1 item'))
    await userEvent.click(screen.getByRole('button', { name: 'Add to cart' }))
    await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 2 items'))
  })

  it('lists the cart: how many of each, the total, and taking one out', async () => {
    const first = pending().length
    serveCatalogue()
    answerShell()
    renderShop()
    await addFromPanel(2)
    await userEvent.click(cartButton())
    const cart = await screen.findByRole('region', { name: 'Your cart' })
    expect(within(cart).getByText('Your Cart (2)')).toBeInTheDocument()
    expect(within(cart).getByLabelText('Quantity: 2')).toBeInTheDocument()
    expect(within(cart).getByText('Total').nextElementSibling).toHaveTextContent('1K')
    await userEvent.click(within(cart).getByRole('button', { name: 'One less Golden Armor' }))
    expect(within(cart).getByLabelText('Quantity: 1')).toBeInTheDocument()
    // At one, − takes it out, as the trash does.
    expect(within(cart).queryByRole('button', { name: 'One less Golden Armor' })).toBeNull()
    expect(within(cart).getAllByRole('button', { name: 'Remove Golden Armor' })).toHaveLength(2)
    await userEvent.click(within(cart).getAllByRole('button', { name: 'Remove Golden Armor' })[0])
    expect(within(cart).getByText('Your cart is empty.')).toBeInTheDocument()
    expect(within(cart).getByRole('button', { name: 'Checkout' })).toBeDisabled()
    const events = pending().slice(first)
    expect(events.filter((event) => ['Shop Added To Cart', 'shop_cart_opened', 'Shop Removed From Cart'].includes(event.event))
      .map((event) => [event.event, event.properties.cart_size, event.properties.platform])).toEqual([
      ['Shop Added To Cart', 1, 'explorer'],
      ['Shop Added To Cart', 2, 'explorer'],
      ['shop_cart_opened', 2, 'explorer'],
      ['Shop Removed From Cart', 0, 'explorer']
    ])
  })

  it.each([
    ['has ended, at the price before it', -60, '500'],
    ['still runs, at the sale\'s price', 3600, '400']
  ])('adds an item whose creator\'s sale %s', async (_, endsIn, total) => {
    serveCatalogue([], [row], { priceCredits: 400, compareAtCredits: 500, saleEndsAt: Math.floor(Date.now() / 1000) + endsIn })
    answerShell()
    renderShop()
    await addFromPanel()
    await userEvent.click(cartButton())
    const cart = await screen.findByRole('region', { name: 'Your cart' })
    expect(within(cart).getByText('Total').nextElementSibling).toHaveTextContent(total)
  })

  it('keeps a guest’s cart for the account that signs in', async () => {
    serveCatalogue()
    // A guest login: the shell names its ephemeral account, which is no one's cart.
    answerShell({ v: 1, buyer: '0x' + '55'.repeat(20), wallet: null, credits: false, reason: 'guest' })
    renderShop()
    await addFromPanel(2)
    await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 2 items'))
    cleanup()
    // Signed in (the app loads again for the account).
    answerShell()
    renderShop()
    await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 2 items'))
    await waitFor(() => expect(localStorage.getItem(`dcl-inworld-shop:cart:v2:${BUYER}`) ?? '').toContain('Golden Armor'))
    expect(localStorage.getItem('dcl-inworld-shop:cart:v2:guest')).toBeNull()
    expect(localStorage.getItem(`dcl-inworld-shop:cart:v2:${'0x' + '55'.repeat(20)}`)).toBeNull()
  })

  it('moves the focus to the cart’s title when the focused button’s line goes', async () => {
    serveCatalogue()
    answerShell()
    renderShop()
    await addFromPanel()
    await userEvent.click(cartButton())
    const cart = await screen.findByRole('region', { name: 'Your cart' })
    const trash = within(cart).getAllByRole('button', { name: 'Remove Golden Armor' })[1]
    trash.focus()
    await userEvent.keyboard('{Enter}')
    await waitFor(() => expect(within(cart).getByText('Your cart is empty.')).toBeInTheDocument())
    expect(document.activeElement).toBe(within(cart).getByRole('heading', { name: 'Your Cart (0)' }))
  })

  it('closes on Escape (the HUD’s cancel, which the engine sends) and on a press anywhere else', async () => {
    serveCatalogue()
    answerShell()
    renderShop()
    await addFromPanel()
    await userEvent.click(cartButton())
    await screen.findByRole('region', { name: 'Your cart' })
    act(() => void expect(dispatchCancelLayer()).toBe(true))
    await waitFor(() => expect(screen.queryByRole('region', { name: 'Your cart' })).toBeNull())
    // The focus goes back to the cart button.
    expect(document.activeElement).toBe(cartButton())
    await userEvent.click(cartButton())
    await screen.findByRole('region', { name: 'Your cart' })
    await userEvent.click(screen.getByRole('heading', { name: 'Shop' }))
    await waitFor(() => expect(screen.queryByRole('region', { name: 'Your cart' })).toBeNull())
  })

  it('asks the shell to buy the cart’s items on CHECKOUT, marked as the cart’s, and closes', async () => {
    serveCatalogue()
    answerShell()
    renderShop()
    await addFromPanel(3)
    await userEvent.click(cartButton())
    await userEvent.click(within(await screen.findByRole('region', { name: 'Your cart' })).getByRole('button', { name: 'Checkout' }))
    await waitFor(() => expect(shell.request).toHaveBeenCalledWith('shop.buy', expect.anything()))
    const [, params] = shell.request.mock.calls.find(([m]) => m === 'shop.buy')!
    expect(params).toEqual({ v: 1, items: [{ contract: CONTRACT, itemId: '1', quantity: 3 }], method: 'credits', cart: true, input: 'pointer' })
    expect(screen.queryByRole('region', { name: 'Your cart' })).toBeNull()
  })

  /** The shell's usual answers, with `shop.buy` failing with `error`. */
  const failBuy = (error: Error): void => {
    answerShell()
    const answered = shell.request.getMockImplementation()!
    shell.request.mockImplementation(async (method: string, params?: unknown) => {
      if (method === 'shop.buy') throw error
      return answered(method, params)
    })
  }

  // One test, busy first: a toast outlives its test (the toasts' store is the module's, and lets go on a timer).
  // answerShell's capabilities don't say `codedErrors`: a shell from before codes, busy by a code or in its words alone.
  it('says nothing on CHECKOUT while the shell is busy with another purchase, and that it couldn’t open when the shell refuses', async () => {
    const COULD_NOT_OPEN = "The purchase couldn't open. Try again in a moment."
    const checkout = async (): Promise<void> => {
      shell.request.mockClear()
      await userEvent.click(cartButton())
      await userEvent.click(within(await screen.findByRole('region', { name: 'Your cart' })).getByRole('button', { name: 'Checkout' }))
      await waitFor(() => expect(shell.request).toHaveBeenCalledWith('shop.buy', expect.anything()))
    }
    serveCatalogue()
    failBuy(shopBusy())
    renderShop()
    await addFromPanel()
    await checkout()
    // Its dialog is what the buyer sees.
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)))
    expect(screen.queryByText(COULD_NOT_OPEN)).toBeNull()
    failBuy(new Error(LEGACY_SHOP_BUSY_MESSAGE))
    await checkout()
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)))
    expect(screen.queryByText(COULD_NOT_OPEN)).toBeNull()
    failBuy(new Error('refused'))
    await checkout()
    expect(await screen.findByText(COULD_NOT_OPEN)).toBeInTheDocument()
  })

  it('buys an outfit on its BUY in one purchase, not as the cart’s, and leaves the cart as it was', async () => {
    serveCatalogue([{ id: 'o1', name: 'Neon Night', thumbnailHash: '', items: [{ contractAddress: CONTRACT, itemId: '1' }], gradientFrom: '#ff0000', gradientTo: '#0000ff' }])
    answerShell()
    renderShop()
    await addFromPanel()
    await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 1 item'))
    await userEvent.click(screen.getByRole('tab', { name: 'All' }))
    const tile = (await screen.findByRole('button', { name: 'Try on Neon Night' }, { timeout: 5000 })).parentElement!
    await userEvent.click(await within(tile).findByRole('button', { name: 'Buy Neon Night' }))
    await waitFor(() => expect(shell.request).toHaveBeenCalledWith('shop.buy', expect.anything()))
    const [, params] = shell.request.mock.calls.find(([m]) => m === 'shop.buy')!
    expect(params).toEqual({ v: 1, items: [{ contract: CONTRACT, itemId: '1', quantity: 1 }], method: 'credits', input: 'pointer' })
    expect(cartButton()).toHaveAccessibleName('Cart, 1 item')
  })

  // Two items, of which the catalogue knows only the Golden Armor: the outfit can't be priced here.
  const HALF_KNOWN = { id: 'o2', name: 'Half Known', thumbnailHash: '', items: [{ contractAddress: CONTRACT, itemId: '1' }, { contractAddress: CONTRACT, itemId: '9' }], gradientFrom: '#ff0000', gradientTo: '#0000ff' }
  const outfitBuy = async (name: string): Promise<HTMLElement> => {
    const tile = (await screen.findByRole('button', { name: `Try on ${name}` }, { timeout: 5000 })).parentElement!
    return within(tile).findByRole('button', { name: `Buy ${name}` })
  }
  const continueToWeb = async (): Promise<void> => {
    const dialog = await screen.findByRole('dialog', {}, { timeout: 5000 })
    expect(within(dialog).getByText('You will be redirected to the web Shop')).toBeInTheDocument()
    await userEvent.click(within(dialog).getByRole('button', { name: 'CONTINUE' }))
  }

  it('sends an outfit it can’t price in credits to the web Shop on its BUY', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    serveCatalogue([HALF_KNOWN])
    answerShell()
    renderShop()
    await userEvent.click(await screen.findByRole('tab', { name: 'All' }))
    await userEvent.click(await outfitBuy('Half Known'))
    await continueToWeb()
    expect(open).toHaveBeenCalledWith(expect.stringContaining('/shop/items/outfits/o2'), '_blank', 'noopener')
    expect(shell.request).not.toHaveBeenCalledWith('shop.buy', expect.anything())
  })

  // The Ethereum item at the Golden Armor's address and ID, listed first: credits buy only the Polygon one.
  const ethereumTwin = { ...row, name: 'Ethereum Armor', network: 'ETHEREUM', chainId: 1 }
  const lookOn = (network?: string) => ({
    id: 'o3',
    name: 'Twin Look',
    thumbnailHash: '',
    items: [{ contractAddress: CONTRACT, itemId: '1', ...(network ? { network } : {}) }],
    gradientFrom: '#ff0000',
    gradientTo: '#0000ff'
  })

  for (const [order, rows] of [
    ['listed first', [ethereumTwin, row]],
    ['listed second', [row, ethereumTwin]]
  ] as const) {
    it(`sends an outfit that names the Ethereum item (${order}) to the web Shop on its BUY, though its Polygon twin sells in credits`, async () => {
      const open = vi.spyOn(window, 'open').mockReturnValue(null)
      serveCatalogue([lookOn('ETHEREUM')], [...rows])
      answerShell()
      renderShop()
      await userEvent.click(await screen.findByRole('tab', { name: 'All' }))
      await userEvent.click(await outfitBuy('Twin Look'))
      await continueToWeb()
      expect(open).toHaveBeenCalledWith(expect.stringContaining('/shop/items/outfits/o3'), '_blank', 'noopener')
      expect(shell.request).not.toHaveBeenCalledWith('shop.buy', expect.anything())
    })
  }

  it('sends an outfit saved without a network to the web Shop on its BUY when both networks have its item', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    serveCatalogue([lookOn()], [row, ethereumTwin])
    answerShell()
    renderShop()
    await userEvent.click(await screen.findByRole('tab', { name: 'All' }))
    await userEvent.click(await outfitBuy('Twin Look'))
    await continueToWeb()
    expect(open).toHaveBeenCalledWith(expect.stringContaining('/shop/items/outfits/o3'), '_blank', 'noopener')
    expect(shell.request).not.toHaveBeenCalledWith('shop.buy', expect.anything())
  })

  it('buys the Polygon item an outfit names on its BUY, past the Ethereum twin listed first', async () => {
    serveCatalogue([lookOn('MATIC')], [ethereumTwin, row])
    answerShell()
    renderShop()
    await userEvent.click(await screen.findByRole('tab', { name: 'All' }))
    const buy = await outfitBuy('Twin Look')
    await waitFor(() => expect(within(buy.parentElement!.parentElement!).getByText('500')).toBeInTheDocument())
    await userEvent.click(buy)
    await waitFor(() => expect(shell.request).toHaveBeenCalledWith('shop.buy', expect.anything()))
    const [, params] = shell.request.mock.calls.find(([m]) => m === 'shop.buy')!
    expect(params).toMatchObject({ items: [{ contract: CONTRACT, itemId: '1', quantity: 1 }] })
  })

  it('sends an outfit to the web Shop when the shell can’t open its purchase', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    serveCatalogue([{ id: 'o1', name: 'Neon Night', thumbnailHash: '', items: [{ contractAddress: CONTRACT, itemId: '1' }], gradientFrom: '#ff0000', gradientTo: '#0000ff' }])
    answerShell()
    const answered = shell.request.getMockImplementation()!
    shell.request.mockImplementation(async (method: string, params?: unknown) => {
      if (method === 'shop.buy') throw new Error('refused')
      return answered(method, params)
    })
    renderShop()
    await userEvent.click(await screen.findByRole('tab', { name: 'All' }))
    await userEvent.click(await outfitBuy('Neon Night'))
    await continueToWeb()
    expect(open).toHaveBeenCalledWith(expect.stringContaining('/shop/items/outfits/o1'), '_blank', 'noopener')
  })

  for (const [busy, error] of [
    ['by its code', shopBusy()],
    ['in the words alone of a shell from before codes', new Error(LEGACY_SHOP_BUSY_MESSAGE)]
  ] as const) {
    it(`sends an outfit nowhere while the shell is busy with another purchase (${busy}): its dialog is what the buyer sees`, async () => {
      serveCatalogue([{ id: 'o1', name: 'Neon Night', thumbnailHash: '', items: [{ contractAddress: CONTRACT, itemId: '1' }], gradientFrom: '#ff0000', gradientTo: '#0000ff' }])
      failBuy(error)
      renderShop()
      await userEvent.click(await screen.findByRole('tab', { name: 'All' }))
      await userEvent.click(await outfitBuy('Neon Night'))
      await waitFor(() => expect(shell.request).toHaveBeenCalledWith('shop.buy', expect.anything()))
      await act(() => new Promise((resolve) => setTimeout(resolve, 50)))
      expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
    })
  }

  it('offers no price or BUY on an outfit with no items', async () => {
    serveCatalogue([{ id: 'o0', name: 'Empty Look', thumbnailHash: '', items: [], gradientFrom: '#ff0000', gradientTo: '#0000ff' }])
    answerShell()
    renderShop()
    await userEvent.click(await screen.findByRole('tab', { name: 'All' }))
    const tile = (await screen.findByRole('button', { name: 'Try on Empty Look' }, { timeout: 5000 })).parentElement!
    await new Promise((r) => setTimeout(r, 50))
    expect(within(tile).getByText('0 Items')).toBeInTheDocument()
    expect(within(tile).queryByText('0', { exact: true })).toBeNull()
    expect(within(tile).queryByRole('button', { name: /^buy/i })).toBeNull()
  })

  const OP = (n: number): string => `0f0e0d0c-0000-4000-8000-${String(n).padStart(12, '0')}`
  const emit = (event: Record<string, unknown>): void =>
    act(() => shell.handlers.get(SHOP_EVENT)?.({ type: SHOP_EVENT, v: 1, buyer: BUYER, items: [{ contract: CONTRACT, itemId: '1', quantity: 1 }], ...event }))

  it('lets go of what a cart purchase bought, once, and keeps an item bought on its own', async () => {
    serveCatalogue()
    answerShell()
    renderShop()
    await addFromPanel(3)
    await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 3 items'))
    emit({ operation: OP(1), state: 'succeeded', txHash: '0xabc' })
    expect(cartButton()).toHaveAccessibleName('Cart, 3 items')
    emit({ operation: OP(2), state: 'succeeded', txHash: '0xabc', cart: true })
    await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 2 items'))
    // Heard again (GO TO BACKPACK publishes it again): nothing more leaves.
    emit({ operation: OP(2), state: 'succeeded', txHash: '0xabc', cart: true, next: 'backpack' })
    expect(cartButton()).toHaveAccessibleName('Cart, 2 items')
  })

  it("leaves the Go to backpack of a cart purchase the passport's BUY showed again, still settling, to the passport, and still lets go of what it bought", async () => {
    serveCatalogue()
    answerShell()
    const props = renderShop()
    await addFromPanel(3)
    await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 3 items'))
    // The passport's BUY on the item: the shell answers with the cart's purchase holding it, still settling, shown again.
    const passport = new Set<(message: Record<string, unknown>) => void>()
    const own: SceneShell = {
      request: (async () => ({ v: 1, operation: OP(5), buyer: BUYER, state: 'pending', items: [{ contract: CONTRACT, itemId: '1', quantity: 1 }], cart: true })) as unknown as SceneShell['request'],
      listen: (_type, handler) => {
        passport.add(handler)
        return () => passport.delete(handler)
      }
    }
    const onBackpack = vi.fn()
    expect(await openItemPurchase({ contract: CONTRACT, itemId: '1' }, 'pointer', onBackpack, undefined, own)).toBe('busy')
    // Each event reaches the Shop's page and the passport, as the shell's posts reach every listener.
    const post = (event: Record<string, unknown>): void => {
      emit(event)
      act(() => passport.forEach((heard) => heard({ type: SHOP_EVENT, v: 1, buyer: BUYER, items: [{ contract: CONTRACT, itemId: '1', quantity: 1 }], ...event })))
    }
    post({ operation: OP(5), state: 'succeeded', txHash: '0xabc', cart: true })
    await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 2 items'))
    post({ operation: OP(5), state: 'succeeded', txHash: '0xabc', cart: true, next: 'backpack' })
    post({ operation: OP(5), state: 'succeeded', txHash: '0xabc', cart: true, next: 'backpack' })
    expect(onBackpack).toHaveBeenCalledTimes(1)
    expect(props.onNavigate).not.toHaveBeenCalledWith('backpack')
    expect(cartButton()).toHaveAccessibleName('Cart, 2 items')
  })

  it("leaves a checkout's Go to backpack, said on its last part, to the passport following the part holding its item", async () => {
    serveCatalogue()
    answerShell()
    const props = renderShop()
    await addFromPanel(3)
    await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 3 items'))
    // The passport's BUY on the item: the shell answers with the checkout's first part, which holds it, still settling.
    const passport = new Set<(message: Record<string, unknown>) => void>()
    const own: SceneShell = {
      request: (async () => ({ v: 1, operation: OP(6), buyer: BUYER, state: 'pending', items: [{ contract: CONTRACT, itemId: '1', quantity: 1 }], cart: true })) as unknown as SceneShell['request'],
      listen: (_type, handler) => {
        passport.add(handler)
        return () => passport.delete(handler)
      }
    }
    const onBackpack = vi.fn()
    expect(await openItemPurchase({ contract: CONTRACT, itemId: '1' }, 'pointer', onBackpack, undefined, own)).toBe('busy')
    const post = (event: Record<string, unknown>): void => {
      emit(event)
      act(() => passport.forEach((heard) => heard({ type: SHOP_EVENT, v: 1, buyer: BUYER, items: [{ contract: CONTRACT, itemId: '1', quantity: 1 }], ...event })))
    }
    const last = { operation: OP(7), state: 'succeeded', txHash: '0xabc', cart: true, items: [{ contract: CONTRACT, itemId: '2', quantity: 1 }] }
    post({ operation: OP(6), state: 'succeeded', txHash: '0xabc', cart: true })
    post(last)
    post({ ...last, next: 'backpack', parts: [OP(6), OP(7)] })
    post({ ...last, next: 'backpack', parts: [OP(6), OP(7)] })
    expect(onBackpack).toHaveBeenCalledTimes(1)
    expect(props.onNavigate).not.toHaveBeenCalledWith('backpack')
  })

  it('leaves another account’s purchase to that account’s cart', async () => {
    serveCatalogue()
    answerShell()
    renderShop()
    await addFromPanel()
    await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 1 item'))
    emit({ operation: OP(3), buyer: '0x' + '44'.repeat(20), state: 'succeeded', txHash: '0xabc', cart: true })
    expect(cartButton()).toHaveAccessibleName('Cart, 1 item')
  })

  it('takes out what the cart bought while the app wasn’t listening, from the shell’s status', async () => {
    localStorage.setItem(
      `dcl-inworld-shop:cart:v2:${BUYER}`,
      JSON.stringify({ v: 2, lines: [{ contract: CONTRACT, itemId: '1', quantity: 2, name: 'Golden Armor', rarity: 'epic', category: 'upper_body', creator: CREATOR, credits: 500, available: 35, addedAt: 1 }], applied: [] })
    )
    serveCatalogue()
    answerShell()
    const usual = shell.request.getMockImplementation()!
    shell.request.mockImplementation(async (method: string, params?: unknown) =>
      method === 'shop.status' ? [{ v: 1, operation: OP(4), buyer: BUYER, state: 'succeeded', items: [{ contract: CONTRACT, itemId: '1', quantity: 1 }], cart: true }] : usual(method, params)
    )
    renderShop()
    await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 1 item'))
  })

  describe('a mixed checkout part, which leaves the cart by its receipt', () => {
    const receipt = (op: string, over: Record<string, unknown> = {}) => ({ buyer: BUYER, operation: op, items: [{ contract: CONTRACT, itemId: '1', quantity: 1 }], boughtAt: Date.now(), acked: false, auto: true, ...over })
    const acks = () => shell.request.mock.calls.filter(([method]) => method === 'shop.cartApplied' || method === 'shop.cartResolved')

    // The origin's lock across tabs (Web Locks), which receipts are taken under alone; jsdom has none.
    const locks = { request: <T,>(_name: string, fn: () => T): Promise<T> => Promise.resolve().then(fn) }
    beforeEach(() => {
      Object.defineProperty(navigator, 'locks', { value: locks, configurable: true })
      serveCatalogue()
      answerShell({ v: 1, buyer: BUYER, wallet: 'web3', credits: true, cartReceipts: true })
      const usual = shell.request.getMockImplementation()!
      shell.request.mockImplementation(async (method: string, params?: unknown) => (method === 'shop.cartApplied' || method === 'shop.cartResolved' ? { v: 1 } : usual(method, params)))
    })
    afterEach(() => {
      delete (navigator as { locks?: unknown }).locks
    })

    it('takes it out once, however often it is heard, and tells the shell once it is kept', async () => {
      renderShop()
      await addFromPanel(2)
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 2 items'))
      emit({ operation: OP(5), state: 'succeeded', cartReceipt: receipt(OP(5)) })
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 1 item'))
      await waitFor(() => expect(acks()).toEqual([['shop.cartApplied', { v: 1, operation: OP(5) }]]))
      emit({ operation: OP(5), state: 'succeeded', cartReceipt: receipt(OP(5)) })
      await waitFor(() => expect(acks()).toHaveLength(2))
      expect(cartButton()).toHaveAccessibleName('Cart, 1 item')
      expect(acks()[1]).toEqual(['shop.cartApplied', { v: 1, operation: OP(5) }])
    })

    it('does nothing for a part the shell already has acknowledged', async () => {
      renderShop()
      await addFromPanel(2)
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 2 items'))
      emit({ operation: OP(6), state: 'succeeded', cartReceipt: receipt(OP(6), { acked: true }) })
      await new Promise((resolve) => setTimeout(resolve, 20))
      expect(cartButton()).toHaveAccessibleName('Cart, 2 items')
      expect(acks()).toHaveLength(0)
    })

    it('takes nothing out of a part past its window, tells the shell nothing, and lists it for the buyer to settle', async () => {
      renderShop()
      await addFromPanel(2)
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 2 items'))
      const rows = renderHook(() => useCartReconciliations(BUYER))
      emit({ operation: OP(7), state: 'succeeded', cartReceipt: receipt(OP(7), { auto: false }) })
      await waitFor(() => expect(rows.result.current.map((r) => r.operation)).toContain(OP(7)))
      expect(cartButton()).toHaveAccessibleName('Cart, 2 items')
      expect(acks()).toHaveLength(0)
    })

    it('says it takes receipts on CHECKOUT, to a shell whose capabilities say it delivers them', async () => {
      renderShop()
      await addFromPanel()
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 1 item'))
      await userEvent.click(cartButton())
      await userEvent.click(await screen.findByRole('button', { name: /checkout/i }))
      await waitFor(() => expect(shell.request).toHaveBeenCalledWith('shop.buy', expect.objectContaining({ cart: true, receipts: true })))
    })

    it('buys the cart as storage holds it on CHECKOUT, at its stamp, to a shell that buys a cart at it', async () => {
      answerShell({ v: 1, buyer: BUYER, wallet: 'web3', credits: true, cartReceipts: true, cartStamp: true })
      renderShop()
      await addFromPanel()
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 1 item'))
      await userEvent.click(cartButton())
      // Another tab writes the cart between this render and the click: two of it now, under its own stamp.
      const key = `dcl-inworld-shop:cart:v2:${BUYER.toLowerCase()}`
      const stored = JSON.parse(localStorage.getItem(key)!) as { lines: { quantity: number }[]; stamp: string }
      expect(stored.stamp).toEqual(expect.any(String))
      localStorage.setItem(key, JSON.stringify({ ...stored, lines: stored.lines.map((l) => ({ ...l, quantity: 2 })), stamp: 'other-tab-0001' }))
      await userEvent.click(await screen.findByRole('button', { name: /checkout/i }))
      await waitFor(() =>
        expect(shell.request).toHaveBeenCalledWith('shop.buy', expect.objectContaining({ cart: true, receipts: true, cartStamp: 'other-tab-0001', items: [{ contract: CONTRACT, itemId: '1', quantity: 2 }] }))
      )
    })

    it('asks the shell to sign a guest in on CHECKOUT, with no stamp and their cart left as it is', async () => {
      // A guest login, to a shell that buys a cart at its stamp: the guest's cart has none.
      answerShell({ v: 1, buyer: '0x' + '55'.repeat(20), wallet: null, credits: false, reason: 'guest', cartReceipts: true, cartStamp: true })
      renderShop()
      await addFromPanel()
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 1 item'))
      const kept = localStorage.getItem('dcl-inworld-shop:cart:v2:guest')
      await userEvent.click(cartButton())
      await userEvent.click(await screen.findByRole('button', { name: /checkout/i }))
      await waitFor(() => expect(shell.request).toHaveBeenCalledWith('shop.buy', expect.anything()))
      const [, params] = shell.request.mock.calls.find(([m]) => m === 'shop.buy')!
      expect(params).toMatchObject({ v: 1, items: [{ contract: CONTRACT, itemId: '1', quantity: 1 }], method: 'credits', cart: true })
      expect(params).not.toHaveProperty('cartStamp')
      expect(screen.queryByText(/couldn't be saved/)).toBeNull()
      expect(localStorage.getItem('dcl-inworld-shop:cart:v2:guest')).toBe(kept)
    })

    it.each([
      ['its only line has no units', (stored: { lines: { quantity: number }[] }) => JSON.stringify({ ...stored, lines: [{ ...stored.lines[0], quantity: 0 }] })],
      ['it isn’t JSON', () => '{not json']
    ])('says to change a cart none of which it can read on CHECKOUT (%s), and asks the shell for nothing', async (_case, broken) => {
      answerShell({ v: 1, buyer: BUYER, wallet: 'web3', credits: true, cartReceipts: true, cartStamp: true })
      renderShop()
      await addFromPanel()
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 1 item'))
      await userEvent.click(cartButton())
      const key = `dcl-inworld-shop:cart:v2:${BUYER.toLowerCase()}`
      const raw = broken(JSON.parse(localStorage.getItem(key)!) as { lines: { quantity: number }[] })
      localStorage.setItem(key, raw)
      // Toasts outlive their test (the module's store): a new one is what this CHECKOUT said.
      const said = (): number => screen.queryAllByText(/couldn't read your cart, so nothing was bought. Change your cart/).length
      const before = said()
      await userEvent.click(await screen.findByRole('button', { name: /checkout/i }))
      await waitFor(() => expect(said()).toBeGreaterThan(before))
      expect(shell.request.mock.calls.some(([method]) => method === 'shop.buy')).toBe(false)
      expect(localStorage.getItem(key)).toBe(raw)
    })

    it('says to change a cart it can’t read whole on CHECKOUT, and asks the shell for nothing', async () => {
      answerShell({ v: 1, buyer: BUYER, wallet: 'web3', credits: true, cartReceipts: true, cartStamp: true })
      renderShop()
      await addFromPanel()
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 1 item'))
      // Another writer leaves a second line with no units: the cart shows the first, and can't be bought from as it stands.
      const key = `dcl-inworld-shop:cart:v2:${BUYER.toLowerCase()}`
      const stored = JSON.parse(localStorage.getItem(key)!) as { lines: { itemId: string; quantity: number }[] }
      const raw = JSON.stringify({ ...stored, lines: [...stored.lines, { ...stored.lines[0], itemId: '2', quantity: 0 }] })
      localStorage.setItem(key, raw)
      await userEvent.click(cartButton())
      // Toasts outlive their test (the module's store): a new one is what this CHECKOUT said.
      const said = (): number => screen.queryAllByText(/couldn't read your cart, so nothing was bought. Change your cart/).length
      const before = said()
      await userEvent.click(await screen.findByRole('button', { name: /checkout/i }))
      await waitFor(() => expect(said()).toBeGreaterThan(before))
      expect(shell.request.mock.calls.some(([method]) => method === 'shop.buy')).toBe(false)
      expect(localStorage.getItem(key)).toBe(raw)
    })

    it('stamps no older cart without a lock across tabs on CHECKOUT: it says why and asks the shell for nothing', async () => {
      answerShell({ v: 1, buyer: BUYER, wallet: 'web3', credits: true, cartReceipts: true, cartStamp: true })
      renderShop()
      await addFromPanel()
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 1 item'))
      await userEvent.click(cartButton())
      // Last written by an older page (no stamp), in a browser without Web Locks.
      const key = `dcl-inworld-shop:cart:v2:${BUYER.toLowerCase()}`
      const { stamp: _stamp, ...older } = JSON.parse(localStorage.getItem(key)!) as { stamp?: string }
      const raw = JSON.stringify(older)
      localStorage.setItem(key, raw)
      delete (navigator as { locks?: unknown }).locks
      const said = (): number => screen.queryAllByText(/can't keep a purchase from your cart to one window, so nothing was bought/).length
      const before = said()
      await userEvent.click(await screen.findByRole('button', { name: /checkout/i }))
      await waitFor(() => expect(said()).toBeGreaterThan(before))
      expect(shell.request.mock.calls.some(([method]) => method === 'shop.buy')).toBe(false)
      expect(localStorage.getItem(key)).toBe(raw)
    })

    it('asks the shell for nothing on CHECKOUT while a change of the cart isn’t saved', async () => {
      answerShell({ v: 1, buyer: BUYER, wallet: 'web3', credits: true, cartReceipts: true, cartStamp: true })
      renderShop()
      await addFromPanel()
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 1 item'))
      // Storage refuses the next write of the cart: the second unit is this page's only, kept to replay.
      const real = Storage.prototype.setItem
      const refuse = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, k: string, v: string) {
        if (k.startsWith('dcl-inworld-shop:cart:v2:')) throw new Error('full')
        real.call(this, k, v)
      })
      try {
        await addFromPanel()
        await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 2 items'))
        await userEvent.click(cartButton())
        await userEvent.click(await screen.findByRole('button', { name: /checkout/i }))
        expect(await screen.findByText(/couldn't be saved, so nothing was bought/)).toBeInTheDocument()
        expect(shell.request.mock.calls.some(([method]) => method === 'shop.buy')).toBe(false)
      } finally {
        refuse.mockRestore()
      }
    })

    it('says nothing of receipts, and takes none, from a page without a lock across tabs', async () => {
      delete (navigator as { locks?: unknown }).locks
      renderShop()
      await addFromPanel(2)
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 2 items'))
      emit({ operation: OP(8), state: 'succeeded', cartReceipt: receipt(OP(8)) })
      await new Promise((resolve) => setTimeout(resolve, 20))
      expect(cartButton()).toHaveAccessibleName('Cart, 2 items')
      expect(acks()).toHaveLength(0)
      await userEvent.click(cartButton())
      await userEvent.click(await screen.findByRole('button', { name: /checkout/i }))
      await waitFor(() => expect(shell.request).toHaveBeenCalledWith('shop.buy', expect.objectContaining({ cart: true })))
      expect(shell.request.mock.calls.find(([method]) => method === 'shop.buy')![1]).not.toHaveProperty('receipts')
    })

    it('takes nothing out, and tells the shell nothing, when it acknowledged the part while the delivery waited for the lock', async () => {
      renderShop()
      await addFromPanel(2)
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 2 items'))
      let open!: () => void
      const gate = new Promise<void>((resolve) => (open = resolve))
      Object.defineProperty(navigator, 'locks', { value: { request: <T,>(_n: string, fn: () => T): Promise<T> => gate.then(fn) }, configurable: true })
      emit({ operation: OP(10), state: 'succeeded', cartReceipt: receipt(OP(10)) })
      emit({ operation: OP(10), state: 'succeeded', cartReceipt: receipt(OP(10), { acked: true }) })
      open()
      await new Promise((resolve) => setTimeout(resolve, 30))
      expect(cartButton()).toHaveAccessibleName('Cart, 2 items')
      expect(acks()).toHaveLength(0)
    })

    it('ends a row action queued behind the lock once the shell acknowledges the part: nothing changes, nothing is told', async () => {
      renderShop()
      await addFromPanel(2)
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 2 items'))
      const rows = renderHook(() => useCartReconciliations(BUYER))
      const actions = [
        (r: ReturnType<typeof receipt>) => beginCartReconcile(r as never),
        (r: ReturnType<typeof receipt>) => editCartReconcile(r as never, { contract: CONTRACT, itemId: '1' }, 1),
        (r: ReturnType<typeof receipt>) => confirmCartReconcile(r as never, [{ contract: CONTRACT, itemId: '1', quantity: 1 }])
      ]
      for (const [i, action] of actions.entries()) {
        const op = OP(20 + i)
        const r = receipt(op, { auto: false })
        emit({ operation: op, state: 'succeeded', cartReceipt: r })
        await waitFor(() => expect(rows.result.current.map((x) => x.operation)).toContain(op))
        if (i > 0) expect(await beginCartReconcile(r as never)).toBe('ready')
        const marker = localStorage.getItem(`dcl-inworld-shop:cart-receipts:v1:${BUYER}`)
        let open!: () => void
        const gate = new Promise<void>((resolve) => (open = resolve))
        Object.defineProperty(navigator, 'locks', { value: { request: <T,>(_n: string, fn: () => T): Promise<T> => gate.then(fn) }, configurable: true })
        const queued = action(r)
        emit({ operation: op, state: 'succeeded', cartReceipt: receipt(op, { acked: true }) })
        open()
        const result = await queued
        expect([true, 'superseded']).toContain(result)
        Object.defineProperty(navigator, 'locks', { value: locks, configurable: true })
        expect(localStorage.getItem(`dcl-inworld-shop:cart-receipts:v1:${BUYER}`)).toBe(marker)
        expect(rows.result.current.map((x) => x.operation)).not.toContain(op)
      }
      expect(cartButton()).toHaveAccessibleName('Cart, 2 items')
      expect(acks()).toHaveLength(0)
    })

    it('never asks the buyer to settle by hand a part the shell acknowledged while an earlier delivery was being taken', async () => {
      renderShop()
      await addFromPanel(2)
      await waitFor(() => expect(cartButton()).toHaveAccessibleName('Cart, 2 items'))
      const rows = renderHook(() => useCartReconciliations(BUYER))
      emit({ operation: OP(9), state: 'succeeded', cartReceipt: receipt(OP(9), { auto: false }) })
      emit({ operation: OP(9), state: 'succeeded', cartReceipt: receipt(OP(9), { acked: true }) })
      await new Promise((resolve) => setTimeout(resolve, 30))
      // The page's list is the page's (an earlier test's part past its window may still be on it): this part isn't.
      expect(rows.result.current.map((r) => r.operation)).not.toContain(OP(9))
      expect(cartButton()).toHaveAccessibleName('Cart, 2 items')
    })
  })
})
