// The web shell's side of Buy Credits (shell/credits/topUp): who may buy, the packs, the payment tab, and what the
// watch of an order comes to. The node (packs, balance, checkout, order status) is a fake here.
import { describe, expect, it, vi } from 'vitest'
import { ShopApiError } from '@shop/api/client'
import type { ShopClient } from '@shop/api/shop'
import type { StoredLogin } from '@explorer-core/features/auth/sso'
import { isShellError } from '@explorer-core/lib/shellReply'
import { CREDITS_BUSY, CREDITS_EVENT, CREDITS_UNAVAILABLE } from '@dcl/one-ui/apps/shop/creditsProtocol'
import type { CreditsTopUpHandlers, CreditsTopUpView } from '@hud/features/credits/topUpTypes'
import type { OrderStatus } from '@dcl/one-ui/apps/shop/credits/payments'
import { createShellTopUp, payable, type ShellTopUpServices } from '../shell/credits/topUp'
import { CARD_CLOSED, CARD_READ_BOUND_MS, type CardPurchases, type UsdBalance } from '@shop/credits/credits'
import type { UsdCents } from '@shop/model/money'

const BUYER = '0x' + 'aa'.repeat(20)
const EXPIRES = new Date(Date.now() + 3_600_000).toISOString()
const LOGIN: StoredLogin = {
  address: BUYER,
  identity: {
    ephemeralIdentity: { address: '0x' + '1'.repeat(40), publicKey: '0x04', privateKey: '0x' + 'ab'.repeat(32) },
    expiration: EXPIRES,
    authChain: [
      { type: 'SIGNER', payload: BUYER, signature: '' },
      { type: 'ECDSA_EPHEMERAL', payload: 'Decentraland Login', signature: '0x' }
    ]
  }
} as StoredLogin
const PACKS = [
  { id: 'pack_5', usd: 5.99, credits: 40, artUrl: 'https://img.test/pack5.webp' },
  { id: 'pack_10', usd: 11.99, credits: 100, bestValue: true, artUrl: 'javascript:alert(1)' }
]
const PAY = 'https://pay.test/c/session_1'
const CLIENT = {} as ShopClient

/** The account's Credits read: `credits` whole Credits, and the card switch. */
const account = (credits: number, cardPurchases: CardPurchases = 'open'): UsdBalance => ({ balanceCents: (credits * 10) as UsdCents, credits, cardPurchases })

function setup(over: Partial<ShellTopUpServices> = {}, opts: { login?: StoredLogin | null; otherDialog?: boolean; statuses?: Array<OrderStatus | Error> } = {}) {
  const views: CreditsTopUpView[] = []
  let handlers: CreditsTopUpHandlers | null = null
  const posts: unknown[] = []
  const analytics = vi.fn()
  const tabs: Array<{ went: string[]; closed: boolean }> = []
  const statuses = [...(opts.statuses ?? [{ status: 'credited', creditsGranted: 40, newBalance: 52 } as OrderStatus])]
  let now = 1_000_000
  const polls: Array<{ intervalMs: number; timeoutMs: number }> = []
  const services: Partial<ShellTopUpServices> = {
    client: () => CLIENT,
    packs: async () => PACKS,
    account: async () => account(12),
    checkout: vi.fn(async () => ({ orderId: 'ord_1', url: PAY, mock: false })),
    // Each watch takes the whole of its time, then answers with the next status given (the last one, once they run out).
    poll: async (_order, phase) => {
      polls.push({ intervalMs: phase.intervalMs, timeoutMs: phase.timeoutMs })
      now += phase.timeoutMs
      const next = statuses.length > 1 ? statuses.shift()! : statuses[0]!
      if (next instanceof Error) throw next
      return next
    },
    sleep: async (ms) => void (now += ms),
    now: () => now,
    ...over
  }
  const topUp = createShellTopUp({
    login: () => (opts.login === undefined ? LOGIN : opts.login),
    ui: {
      show: (v, h) => {
        views.push(v)
        handlers = h
      },
      hide: () => views.push({ step: 'hidden' } as unknown as CreditsTopUpView)
    },
    post: (e) => posts.push(e),
    analytics,
    openPayment: () => {
      const tab = { went: [] as string[], closed: false }
      tabs.push(tab)
      return { go: (url) => void tab.went.push(url), close: () => void (tab.closed = true) }
    },
    otherDialogOpen: () => opts.otherDialog === true,
    services
  })
  const settled = async (): Promise<void> => {
    for (let i = 0; i < 30; i++) await Promise.resolve()
    await new Promise((r) => setTimeout(r, 0))
  }
  const open = async (): Promise<void> => {
    await topUp.request('credits.open', { v: 1 })
    await settled()
  }
  return { topUp, views, posts, analytics, tabs, polls, services, settled, open, handlers: () => handlers!, steps: () => views.map((v) => v.step) }
}

describe('who may buy Credits here', () => {
  it('any signed-in account that is not a guest: no wallet is asked for', async () => {
    expect(await setup().topUp.request('credits.capabilities', undefined)).toEqual({ v: 1, available: true })
    expect(await setup({}, { login: { ...LOGIN, guest: true } as StoredLogin }).topUp.request('credits.capabilities', undefined)).toMatchObject({ available: false, reason: 'guest' })
    expect(await setup({}, { login: null }).topUp.request('credits.capabilities', undefined)).toMatchObject({ available: false, reason: 'signedOut' })
  })

  it("the node's card switch off: Buy Credits is unavailable, saying why; a read that fails leaves it to the node", async () => {
    const asked = vi.fn(async () => account(12, 'paused'))
    expect(await setup({ account: asked }).topUp.request('credits.capabilities', undefined)).toEqual({ v: 1, available: false, reason: 'paused' })
    expect(asked).toHaveBeenCalledWith(BUYER, CLIENT, expect.any(AbortSignal))
    expect(await setup({ account: async () => Promise.reject(new Error('down')) }).topUp.request('credits.capabilities', undefined)).toEqual({ v: 1, available: true })
    // Signed out or a guest, the node is not asked.
    const unasked = vi.fn(async () => account(12))
    await setup({ account: unasked }, { login: null }).topUp.request('credits.capabilities', undefined)
    await setup({ account: unasked }, { login: { ...LOGIN, guest: true } as StoredLogin }).topUp.request('credits.capabilities', undefined)
    expect(unasked).not.toHaveBeenCalled()
  })

  it('a card switch read that does not answer leaves it to the node once the bound passes, well before the app gives up', async () => {
    expect(CARD_READ_BOUND_MS).toBeLessThan(10_000)
    vi.useFakeTimers()
    try {
      let signal: AbortSignal | undefined
      const t = setup({ account: (_a, _c, s) => ((signal = s), new Promise<UsdBalance>(() => {})) })
      let answer: unknown
      void t.topUp.request('credits.capabilities', undefined).then((a) => (answer = a))
      await vi.advanceTimersByTimeAsync(CARD_READ_BOUND_MS - 1)
      expect(answer).toBeUndefined()
      await vi.advanceTimersByTimeAsync(1)
      expect(answer).toEqual({ v: 1, available: true })
      // The read itself is called off.
      expect(signal?.aborted).toBe(true)
    } finally {
      vi.useRealTimers()
    }
  })

  it('a card switch read that answers before the bound is the answer, and the bound passing then changes nothing', async () => {
    vi.useFakeTimers()
    try {
      let signal: AbortSignal | undefined
      const late = (s?: AbortSignal) => (
        (signal = s),
        new Promise<UsdBalance>((resolve) => setTimeout(() => resolve(account(12, 'paused')), CARD_READ_BOUND_MS - 1))
      )
      const t = setup({ account: (_a, _c, s) => late(s) })
      let answer: unknown
      void t.topUp.request('credits.capabilities', undefined).then((a) => (answer = a))
      await vi.advanceTimersByTimeAsync(CARD_READ_BOUND_MS - 1)
      expect(answer).toEqual({ v: 1, available: false, reason: 'paused' })
      // The bound's timer is cleared with the answer: nothing is left to fire or to call the read off.
      expect(vi.getTimerCount()).toBe(0)
      await vi.advanceTimersByTimeAsync(CARD_READ_BOUND_MS)
      expect(signal?.aborted).toBe(false)
      expect(answer).toEqual({ v: 1, available: false, reason: 'paused' })
    } finally {
      vi.useRealTimers()
    }
  })

  it('a dialog opened while the switch is off says why, with no packs, no retry and no payment tab', async () => {
    const t = setup({ account: async () => account(12, 'paused') })
    await t.open()
    expect(t.steps()).toEqual(['loading', 'failed'])
    expect(t.views.at(-1)).toEqual({ step: 'failed', message: CARD_CLOSED.paused, retry: false })
    expect(t.handlers().onBuy).toBeUndefined()
    expect(t.handlers().onRetry).toBeUndefined()
    expect(t.tabs).toHaveLength(0)
    expect(t.services.checkout).not.toHaveBeenCalled()
  })

  it('reads the account once per opening, for both its balance and the card switch', async () => {
    const read = vi.fn(async () => account(12))
    const t = setup({ account: read })
    await t.open()
    expect(t.views.at(-1)).toMatchObject({ step: 'packs', balance: 12 })
    expect(read).toHaveBeenCalledTimes(1)
  })

  it('refuses to open for a guest, while another dialog is up, and while its own is', async () => {
    const guest = await setup({}, { login: { ...LOGIN, guest: true } as StoredLogin }).topUp.request('credits.open', { v: 1 }).catch((e: unknown) => e)
    expect(isShellError(guest, CREDITS_UNAVAILABLE)).toBe(true)
    const busy = await setup({}, { otherDialog: true }).topUp.request('credits.open', { v: 1 }).catch((e: unknown) => e)
    expect(isShellError(busy, CREDITS_BUSY)).toBe(true)
    const t = setup()
    await t.open()
    expect(isShellError(await t.topUp.request('credits.open', { v: 1 }).catch((e: unknown) => e), CREDITS_BUSY)).toBe(true)
    expect(t.topUp.open()).toBe(false)
    expect(t.topUp.dialogOpen()).toBe(true)
  })

  it('admits only how it was pressed from the app', async () => {
    const t = setup()
    await expect(t.topUp.request('credits.open', { v: 1, packId: 'pack_5' })).rejects.toThrow('unexpected credits.open fields: packId')
    await expect(t.topUp.request('credits.open', { v: 2 })).rejects.toThrow('unsupported credits protocol version')
    expect(t.topUp.dialogOpen()).toBe(false)
  })
})

describe('buying a pack', () => {
  it('reports the order from the opened dialog through the confirmed grant', async () => {
    const t = setup()
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.analytics.mock.calls).toEqual([
      [BUYER, 'credits_topup_opened', { source: 'hud' }],
      [BUYER, 'Shop Started Buy Credits', { source: 'hud', pack_usd: 5.99, credits: 40, provider: 'stripe' }],
      [BUYER, 'Shop Redirected To Stripe', { pack_usd: 5.99, credits: 40 }],
      [BUYER, 'Shop Completed Buy Credits', { pack_usd: 5.99, credits: 40, provider: 'stripe' }]
    ])
  })

  it('shows the packs with the balance, drawing only a pack picture that is safe to', async () => {
    const t = setup()
    await t.open()
    expect(t.steps()).toEqual(['loading', 'packs'])
    expect(t.views.at(-1)).toEqual({
      step: 'packs',
      balance: 12,
      packs: [
        { id: 'pack_5', usd: 5.99, credits: 40, artUrl: 'https://img.test/pack5.webp' },
        { id: 'pack_10', usd: 11.99, credits: 100, bestValue: true }
      ]
    })
  })

  it.each([
    ['the second pack when the catalogue flags none, as the node’s never does', [{}, {}, {}], 'b'],
    ['the catalogue’s flagged pack', [{}, {}, { bestValue: true }], 'c'],
    ['no pack when there is only one', [{}], null]
  ])('marks Recommended %s, as the web Shop’s Buy Credits page does', async (_case, flags, recommended) => {
    const packs = flags.map((flag, i) => ({ id: 'abc'[i]!, usd: i + 1, credits: (i + 1) * 10, ...flag }))
    const t = setup({ packs: async () => packs })
    await t.open()
    const view = t.views.at(-1)
    expect(view?.step === 'packs' ? view.packs.filter((p) => p.bestValue).map((p) => p.id) : null).toEqual(recommended ? [recommended] : [])
  })

  it('shows the packs without a balance that could not be read, and offers RETRY when the packs could not', async () => {
    // The account read failed: no balance, and the card switch is left to the node, so the packs can be bought.
    const noBalance = setup({ account: async () => Promise.reject(new Error('down')) })
    await noBalance.open()
    expect(noBalance.views.at(-1)).toMatchObject({ step: 'packs', balance: null })
    expect(noBalance.handlers().onBuy).toBeDefined()

    let fail = true
    const t = setup({ packs: async () => (fail ? Promise.reject(new Error('down')) : PACKS) })
    await t.open()
    expect(t.views.at(-1)).toEqual({ step: 'packsFailed' })
    fail = false
    t.handlers().onRetry!()
    await t.settled()
    expect(t.views.at(-1)).toMatchObject({ step: 'packs' })
  })

  it.each(['pack list', 'checkout'] as const)('uses each Retry button for the %s failure only once', async (failure) => {
    const packs = vi.fn(async () => failure === 'pack list' ? [] : PACKS)
    const t = setup({ packs, checkout: async () => { throw new Error('unavailable') } })
    await t.open()
    if (failure === 'checkout') {
      t.handlers().onBuy!('pack_5')
      await t.settled()
    }

    const retry = t.handlers().onRetry!
    retry()
    retry()
    await t.settled()
    // The old button remains stale after the fetch has finished.
    retry()
    expect(packs).toHaveBeenCalledTimes(2)
    const expected = [BUYER, 'credits_topup_retry_clicked', { pack_usd: failure === 'checkout' ? 5.99 : null }]
    const retryEvents = () => t.analytics.mock.calls.filter((call) => call[1] === 'credits_topup_retry_clicked')
    expect(retryEvents()).toEqual([expected])

    if (failure === 'checkout') {
      t.handlers().onBuy!('pack_5')
      await t.settled()
    }
    t.handlers().onRetry!()
    await t.settled()
    expect(packs).toHaveBeenCalledTimes(3)
    expect(retryEvents()).toEqual([expected, expected])
  })

  it('opens the tab in the press, sends it to the payment page, and shows the Credits once the order is granted', async () => {
    const t = setup()
    await t.open()
    t.handlers().onBuy!('pack_5')
    // the tab is opened before the node answers
    expect(t.tabs).toEqual([{ went: [], closed: false }])
    await t.settled()
    expect(t.services.checkout).toHaveBeenCalledWith('pack_5', CLIENT, expect.objectContaining({ live: expect.any(Function) }))
    expect(t.tabs).toEqual([{ went: [PAY], closed: false }])
    expect(t.steps()).toEqual(['loading', 'packs', 'creating', 'waiting', 'credited'])
    expect(t.views[3]).toMatchObject({ step: 'waiting', url: PAY })
    expect(t.views.at(-1)).toEqual({ step: 'credited', credits: 40, balance: 52, artUrl: 'https://img.test/pack5.webp' })
    expect(t.posts).toEqual([{ type: CREDITS_EVENT, v: 1, state: 'credited' }])
    t.handlers().onClose()
    expect(t.topUp.dialogOpen()).toBe(false)
  })

  it('reads the balance itself when the order names none, and shows the pack’s own Credits when it names no grant', async () => {
    const t = setup({}, { statuses: [{ status: 'credited' }] })
    await t.open()
    t.handlers().onBuy!('pack_10')
    await t.settled()
    expect(t.views.at(-1)).toEqual({ step: 'credited', credits: 100, balance: 12 })
  })

  it('orders once however often BUY is pressed, and ignores a pack it did not show', async () => {
    const t = setup()
    await t.open()
    const { onBuy } = t.handlers()
    onBuy!('pack_99')
    onBuy!('pack_5')
    onBuy!('pack_5')
    onBuy!('pack_10')
    await t.settled()
    expect(t.services.checkout).toHaveBeenCalledTimes(1)
    expect(t.tabs).toHaveLength(1)
  })

  it('settles with no payment page when the node names none, closing the tab it opened', async () => {
    const t = setup({ checkout: async () => ({ orderId: 'mock_cs_pack_5_1', mock: true }) })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.tabs).toEqual([{ went: [], closed: true }])
    expect(t.views.at(-1)).toMatchObject({ step: 'credited' })
  })
})

describe('a payment that does not start', () => {
  it.each([
    [404, 'Card payments are not available right now.', false],
    [503, 'Card payments are temporarily unavailable. Please try again later.', true],
    [400, 'This pack is not available. Please reload the page and try again.', false],
    [502, 'Something went wrong starting your purchase. Please try again.', true]
  ])('says why for a %i, closes the tab, and offers RETRY only where it can help', async (status, message, retry) => {
    const t = setup({ checkout: async () => Promise.reject(new ShopApiError('refused', status, 'https://node.test/shop-api/v1/pack-orders')) })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.views.at(-1)).toEqual({ step: 'failed', message, retry })
    expect(t.tabs).toEqual([{ went: [], closed: true }])
    expect(t.handlers().onRetry == null).toBe(!retry)
    expect(t.posts).toEqual([])
  })

  it("a 403 CARD_PURCHASES_PAUSED (the switch turned off since the packs were shown) names the switch, with no RETRY", async () => {
    const code = 'CARD_PURCHASES_PAUSED'
    const refused = new ShopApiError('refused', 403, 'https://node.test/shop-api/v1/pack-orders', { code }, code)
    const t = setup({ checkout: async () => Promise.reject(refused) })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.views.at(-1)).toEqual({ step: 'failed', message: CARD_CLOSED.paused, retry: false })
    expect(t.tabs).toEqual([{ went: [], closed: true }])
  })

  it.each([
    ['a plain 403', new ShopApiError('refused', 403, 'https://node.test/shop-api/v1/pack-orders')],
    ['the new-account card limit', new ShopApiError('refused', 403, 'https://node.test/shop-api/v1/pack-orders', { code: 'NEW_ACCOUNT_CARD_LIMIT' }, 'NEW_ACCOUNT_CARD_LIMIT')]
  ])('a 403 that is not the card switch (%s) keeps its message and RETRY', async (_what, refused) => {
    const t = setup({ checkout: async () => Promise.reject(refused) })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.views.at(-1)).toEqual({ step: 'failed', message: 'Something went wrong starting your purchase. Please try again.', retry: true })
    expect(t.handlers().onRetry).toBeDefined()
  })

  it('RETRY goes back to the packs, where another can be bought', async () => {
    let refuse = true
    const t = setup({ checkout: async () => (refuse ? Promise.reject(new Error('network')) : { orderId: 'ord_2', url: PAY, mock: false }) })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.views.at(-1)).toMatchObject({ step: 'failed', retry: true })
    refuse = false
    t.handlers().onRetry!()
    await t.settled()
    expect(t.views.at(-1)).toMatchObject({ step: 'packs' })
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.views.at(-1)).toMatchObject({ step: 'credited' })
  })

  it('opens no payment page that is not https', async () => {
    const t = setup({ checkout: async () => ({ orderId: 'ord_1', url: 'javascript:alert(1)', mock: false }) })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.tabs).toEqual([{ went: [], closed: true }])
    expect(t.views.at(-1)).toMatchObject({ step: 'failed', retry: true })
    expect(payable('https://pay.test/c/1')).toBe(true)
    expect(payable('http://localhost:5000/pay')).toBe(true)
    expect(payable('http://pay.test/c/1')).toBe(false)
    expect(payable('not a url')).toBe(false)
    expect(payable(undefined)).toBe(false)
  })
})

describe('the watch of an order', () => {
  it('watches every 1.5 s for a minute, then every 10 s for ten more, and shows Credits granted late', async () => {
    const t = setup({}, { statuses: [{ status: 'pending' }, { status: 'credited', creditsGranted: 40, newBalance: 52 }] })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.polls).toEqual([
      { intervalMs: 1_500, timeoutMs: 60_000 },
      { intervalMs: 10_000, timeoutMs: 600_000 }
    ])
    // the same step all along: the buyer is still paying in the other tab
    expect(t.steps()).toEqual(['loading', 'packs', 'creating', 'waiting', 'credited'])
  })

  it('reports a pending grant when the poll has seen provider confirmation', async () => {
    const t = setup({}, { statuses: [{ status: 'pending' }] })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.views.at(-1)).toEqual({ step: 'unsettled', pack: { id: 'pack_5', usd: 5.99, credits: 40, artUrl: 'https://img.test/pack5.webp' } })
    expect(t.posts).toEqual([])
    expect(t.analytics.mock.calls.at(-1)).toEqual([
      BUYER, 'Shop Buy Credits Pending', { step: 'grant', pack_usd: 5.99 }
    ])
  })

  it('reports a polling timeout when neither watch could read the order', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    try {
      const t = setup({}, { statuses: [new Error('network')] })
      await t.open()
      t.handlers().onBuy!('pack_5')
      await t.settled()
      expect(t.views.at(-1)).toMatchObject({ step: 'unsettled' })
      expect(t.posts).toEqual([])
      expect(t.analytics.mock.calls.at(-1)).toEqual([
        BUYER, 'Shop Buy Credits Pending', { step: 'poll_timeout', pack_usd: 5.99 }
      ])
    } finally {
      warn.mockRestore()
    }
  })

  it('keeps provider confirmation when the second watch times out without new evidence', async () => {
    const t = setup({}, { statuses: [{ status: 'pending' }, { status: 'poll_timeout' }] })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.analytics.mock.calls.at(-1)).toEqual([
      BUYER, 'Shop Buy Credits Pending', { step: 'grant', pack_usd: 5.99 }
    ])
  })

  it('attributes failure to the grant when the same watch observed payment confirmation', async () => {
    const t = setup({
      poll: async (_order, { onPaymentConfirmed }) => {
        onPaymentConfirmed?.()
        return { status: 'failed' }
      }
    })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.analytics.mock.calls.at(-1)).toEqual([
      BUYER, 'Shop Buy Credits Failed', { step: 'grant', error_code: 'grant_failed', pack_usd: 5.99 }
    ])
  })

  it('says nobody was charged for an abandoned order and reports a failure without payment evidence neutrally', async () => {
    const left = setup({}, { statuses: [{ status: 'abandoned' }] })
    await left.open()
    left.handlers().onBuy!('pack_5')
    await left.settled()
    expect(left.views.at(-1)).toEqual({ step: 'failed', message: 'Purchase cancelled. You were not charged.', retry: true })

    const refused = setup({}, { statuses: [{ status: 'poll_timeout' }, { status: 'failed', error: 'Card declined.' }] })
    await refused.open()
    refused.handlers().onBuy!('pack_5')
    await refused.settled()
    expect(refused.views.at(-1)).toEqual({ step: 'failed', message: 'Card declined.', retry: true })
    expect(refused.analytics.mock.calls.at(-1)).toEqual([
      BUYER, 'Shop Buy Credits Failed', { error_code: 'order_failed', pack_usd: 5.99 }
    ])

    const missing = setup({}, { statuses: [{ status: 'missing' }] })
    await missing.open()
    missing.handlers().onBuy!('pack_5')
    await missing.settled()
    expect(missing.analytics.mock.calls.at(-1)).toEqual([
      BUYER, 'Shop Buy Credits Failed', { step: 'payment', error_code: 'order_missing', pack_usd: 5.99 }
    ])

    const silent = setup({}, { statuses: [{ status: 'failed' }] })
    await silent.open()
    silent.handlers().onBuy!('pack_5')
    await silent.settled()
    expect(silent.views.at(-1)).toMatchObject({ message: 'The payment could not be completed. Please try again.' })
  })

  it('goes on through a read of the order that fails', async () => {
    let reads = 0
    const t = setup({
      poll: async () => {
        if (++reads < 3) throw new Error('network')
        return { status: 'credited', creditsGranted: 40, newBalance: 52 }
      }
    })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(reads).toBe(3)
    expect(t.views.at(-1)).toMatchObject({ step: 'credited' })
  })

  it('CLOSE while waiting takes the dialog away and stops nothing: the app is still told of the Credits', async () => {
    let grant: (status: OrderStatus) => void = () => undefined
    const t = setup({ poll: () => new Promise<OrderStatus>((resolve) => (grant = resolve)) })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.views.at(-1)).toMatchObject({ step: 'waiting' })
    t.handlers().onClose()
    expect(t.topUp.dialogOpen()).toBe(false)
    // the tab stays: the buyer is paying in it
    expect(t.tabs).toEqual([{ went: [PAY], closed: false }])
    expect(t.analytics.mock.calls.at(-1)).toEqual([
      BUYER, 'Shop Buy Credits Cancelled', { pack_usd: 5.99, credits: 40, provider: 'stripe', mode: 'background_handoff' }
    ])
    const shown = t.views.length
    grant({ status: 'credited', creditsGranted: 40, newBalance: 52 })
    await t.settled()
    expect(t.posts).toEqual([{ type: CREDITS_EVENT, v: 1, state: 'credited' }])
    expect(t.analytics.mock.calls.at(-1)).toEqual([
      BUYER, 'Shop Completed Buy Credits', { pack_usd: 5.99, credits: 40, provider: 'stripe' }
    ])
    expect(t.views).toHaveLength(shown)
    // and the dialog opens again meanwhile, from the app or from this page
    expect(t.topUp.open('keyboard')).toBe(true)
  })

  it.each(['failed', 'poll_timeout'] as const)('reports no second terminal outcome after handing off an order that ends %s', async (status) => {
    let settle: (status: OrderStatus) => void = () => undefined
    const outcome = new Promise<OrderStatus>((resolve) => (settle = resolve))
    const t = setup({ poll: () => outcome })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    const close = t.handlers().onClose
    close()
    close()
    settle({ status })
    await t.settled()
    expect(t.analytics.mock.calls.map((call) => call[1])).toEqual([
      'credits_topup_opened', 'Shop Started Buy Credits', 'Shop Redirected To Stripe', 'Shop Buy Credits Cancelled'
    ])
    expect(t.posts).toEqual([])
  })

  it('handles a confirmed grant even when analytics reporting throws', async () => {
    const t = setup()
    t.analytics.mockImplementation(() => { throw new Error('analytics unavailable') })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.posts).toEqual([{ type: CREDITS_EVENT, v: 1, state: 'credited' }])
    expect(t.views.at(-1)).toMatchObject({ step: 'credited' })
  })

  it('closed while the payment page is asked for, opens none and watches nothing', async () => {
    let answer: (session: { orderId: string; url: string; mock: boolean }) => void = () => undefined
    const t = setup({ checkout: () => new Promise((resolve) => (answer = resolve)) })
    await t.open()
    t.handlers().onBuy!('pack_5')
    await t.settled()
    expect(t.views.at(-1)).toMatchObject({ step: 'creating' })
    t.handlers().onClose()
    answer({ orderId: 'ord_1', url: PAY, mock: false })
    await t.settled()
    expect(t.tabs).toEqual([{ went: [], closed: true }])
    expect(t.polls).toEqual([])
  })
})
