// @vitest-environment jsdom
import './test/setup'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { signedFetch } from './auth'
import {
  CreditsServerError,
  authorizePublication,
  cancelCreditsOrder,
  createCreditsCheckout,
  creditsCanPayPublication,
  creditsUrl,
  fetchCreditsBalance,
  pollCreditsOrder
} from './credits'

vi.mock('./auth', () => ({ signedFetch: vi.fn() }))

const ADDRESS = '0x00000000000000000000000000000000000000aa'
const mockedFetch = vi.mocked(signedFetch)

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } })
}

afterEach(() => mockedFetch.mockReset())

describe('fetchCreditsBalance', () => {
  it('reads the USD block of the credits response with an ADR-44 signed request', async () => {
    mockedFetch.mockResolvedValue(
      jsonResponse({ credits: [], totalCredits: '0', usd: { balanceCents: 5600, credits: 560 } })
    )
    await expect(fetchCreditsBalance(ADDRESS)).resolves.toEqual({ credits: 560, balanceCents: 5600, cardPurchases: 'open' })
    const [address, baseUrl, path] = mockedFetch.mock.calls[0]
    expect(address).toBe(ADDRESS)
    expect(baseUrl).toBe(`${window.location.origin}/credits`)
    expect(path).toBe(`/users/${ADDRESS}/credits`)
  })

  it('treats a missing USD block as an empty balance', async () => {
    mockedFetch.mockResolvedValue(jsonResponse({ credits: [], totalCredits: '0' }))
    await expect(fetchCreditsBalance(ADDRESS)).resolves.toEqual({ credits: 0, balanceCents: 0, cardPurchases: 'open' })
  })

  it("carries the node's card switch, closed for any answer it does not know", async () => {
    for (const [sent, read] of [
      ['paused', 'paused'],
      ['not-allowed', 'paused'],
      ['open', 'open'],
      ['limited', 'paused']
    ] as const) {
      mockedFetch.mockResolvedValueOnce(jsonResponse({ usd: { balanceCents: 0, credits: 0 }, cardPurchases: sent }))
      await expect(fetchCreditsBalance(ADDRESS)).resolves.toMatchObject({ cardPurchases: read })
    }
  })

  it('surfaces server failures as CreditsServerError', async () => {
    mockedFetch.mockResolvedValue(jsonResponse({ error: 'nope' }, 500))
    await expect(fetchCreditsBalance(ADDRESS)).rejects.toBeInstanceOf(CreditsServerError)
  })
})

describe('authorizePublication', () => {
  const params = {
    usdPriceCents: 3000,
    chainId: 80002,
    creditsManagerAddress: '0xb65fd692d15c30c3adcacdd5ccf80e1facecfc7c',
    externalCall: { target: '0x1', selector: '0x12345678', data: '0x', expiresAt: 1, salt: '0x2' }
  }
  const authorization = {
    credit: { id: '0x01', amount: '3000000000000000000000', expiresAt: '99', signature: '0xsig' },
    externalCallSignature: '0xext'
  }

  it('posts the fee and external call and returns the signed credit', async () => {
    mockedFetch.mockResolvedValue(jsonResponse(authorization))
    await expect(authorizePublication(ADDRESS, params)).resolves.toEqual(authorization)
    const [, , path, init] = mockedFetch.mock.calls[0]
    expect(path).toBe('/credits/authorize-publication')
    expect(init?.method).toBe('POST')
    expect(JSON.parse(init?.body as string)).toEqual(params)
  })

  it('flags a 402 as insufficient credits', async () => {
    mockedFetch.mockResolvedValue(
      jsonResponse({ error: 'Insufficient credits', balanceCents: 100, requiredCents: 3000 }, 402)
    )
    await expect(authorizePublication(ADDRESS, params)).rejects.toMatchObject({
      name: 'CreditsServerError',
      code: 'insufficient_credits'
    })
  })

  it('rejects an incomplete authorization instead of sending a broken transaction', async () => {
    mockedFetch.mockResolvedValue(jsonResponse({ credit: { id: '0x01' } }))
    await expect(authorizePublication(ADDRESS, params)).rejects.toThrow(/incomplete/)
  })
})

describe('createCreditsCheckout', () => {
  it("words the node's card switch refusal for the creator, not as a failure", async () => {
    mockedFetch.mockResolvedValueOnce(
      jsonResponse({ ok: false, error: 'card purchases are paused', code: 'CARD_PURCHASES_PAUSED' }, 403)
    )
    await expect(createCreditsCheckout(ADDRESS, { packId: 'pack_50', quantity: 1 })).rejects.toMatchObject({
      status: 403,
      message: expect.stringMatching(/^Buying Credits by card is paused for now\./)
    })
  })

  it('names the pack, the quantity and this app as the surface, and returns the hosted checkout', async () => {
    mockedFetch.mockResolvedValue(jsonResponse({ orderId: 'order-1', url: 'https://checkout.example/cs_1' }))
    await expect(createCreditsCheckout(ADDRESS, { packId: 'pack_50', quantity: 2 })).resolves.toEqual({
      orderId: 'order-1',
      url: 'https://checkout.example/cs_1'
    })
    const [, , path, init] = mockedFetch.mock.calls[0]
    expect(path).toBe('/credits/checkout')
    expect(init?.method).toBe('POST')
    expect(JSON.parse(init?.body as string)).toMatchObject({ packId: 'pack_50', quantity: 2, source: 'builder' })
  })

  it('surfaces a refused checkout as CreditsServerError', async () => {
    mockedFetch.mockResolvedValue(jsonResponse({ error: 'Card payments are not available right now.' }, 404))
    await expect(createCreditsCheckout(ADDRESS, { packId: 'pack_50', quantity: 1 })).rejects.toBeInstanceOf(
      CreditsServerError
    )
  })
})

describe('pollCreditsOrder', () => {
  it('waits through the processing states and reports the settled order', async () => {
    mockedFetch
      .mockResolvedValueOnce(jsonResponse({ status: 'initiated' }))
      .mockResolvedValueOnce(new Response(null, { status: 404 }))
      .mockResolvedValueOnce(jsonResponse({ status: 'crediting' }))
      .mockResolvedValueOnce(jsonResponse({ status: 'credited', creditsGranted: 540, newBalance: 600 }))
    await expect(pollCreditsOrder(ADDRESS, 'order-1', { intervalMs: 0 })).resolves.toEqual({
      status: 'credited',
      creditsGranted: 540,
      newBalance: 600
    })
    expect(mockedFetch.mock.calls[0][2]).toBe('/credits/orders/order-1')
  })

  it('gives up as pending when a paid order has not settled in time', async () => {
    mockedFetch.mockResolvedValue(jsonResponse({ status: 'processing' }))
    await expect(pollCreditsOrder(ADDRESS, 'order-1', { intervalMs: 0, timeoutMs: 0 })).resolves.toEqual({
      status: 'pending'
    })
  })

  it('does not promise credits to a buyer who never paid', async () => {
    mockedFetch.mockResolvedValue(jsonResponse({ status: 'initiated' }))
    await expect(pollCreditsOrder(ADDRESS, 'order-1', { intervalMs: 0, timeoutMs: 0 })).resolves.toEqual({
      status: 'initiated'
    })
  })

  it('stops when aborted', async () => {
    mockedFetch.mockResolvedValue(jsonResponse({ status: 'processing' }))
    const controller = new AbortController()
    const poll = pollCreditsOrder(ADDRESS, 'order-1', { intervalMs: 10_000, signal: controller.signal })
    await Promise.resolve()
    controller.abort()
    await expect(poll).rejects.toMatchObject({ name: 'AbortError' })
  })
})

describe('cancelCreditsOrder', () => {
  it('tells the server the buyer walked away and swallows failures', async () => {
    mockedFetch.mockRejectedValue(new Error('offline'))
    await expect(cancelCreditsOrder(ADDRESS, 'order-1')).resolves.toBeUndefined()
    expect(mockedFetch.mock.calls[0][2]).toBe('/credits/orders/order-1/cancel')
    expect(mockedFetch.mock.calls[0][3]?.method).toBe('POST')
  })
})

describe('when choosing the credits server', () => {
  afterEach(() => {
    delete (window as Window & { __CATALYST_BASE__?: string }).__CATALYST_BASE__
  })

  describe('and the page names no node', () => {
    it("should be the credits of the node behind the page's origin", () => {
      expect(creditsUrl()).toBe(`${window.location.origin}/credits`)
    })
  })

  describe.each(['https://node.example/', 'https://decentraland.zone', 'https://decentraland.org', 'https://dcl.dev'])(
    'and the page names the node %s',
    node => {
      it("should be that node's credits, never a hosted credits service", () => {
        ;(window as Window & { __CATALYST_BASE__?: string }).__CATALYST_BASE__ = node
        expect(creditsUrl()).toBe(`${node.replace(/\/$/, '')}/credits`)
      })
    }
  )
})

describe('creditsCanPayPublication', () => {
  describe.each(['localhost:5212', 'dcl.dev', 'create.dcl.live', 'creators.example.org'])(
    'when the page is on %s, where the node serving it also serves the builder',
    host => {
      it('should offer the credits of that node', () => {
        expect(creditsCanPayPublication(host)).toBe(true)
      })
    }
  )

  describe.each(['decentraland.org', 'decentraland.today', 'decentraland.zone'])(
    'when the page is on %s, where the drafts live in the environment\u2019s builder',
    host => {
      it('should leave the fee to MANA, since the node holds no draft to co-sign for', () => {
        expect(creditsCanPayPublication(host)).toBe(false)
      })
    }
  )
})

it('retains and explains the new-account card limits', async () => {
  const limits = {
    code: 'NEW_ACCOUNT_CARD_LIMIT',
    dailyLimitUsdCents: 3000,
    weeklyLimitUsdCents: 10000,
    remainingUsdCents: 549
  }
  mockedFetch.mockResolvedValue(jsonResponse({ ...limits, error: 'limit reached' }, 403))
  await expect(createCreditsCheckout(ADDRESS, { packId: 'pack_50', quantity: 1 })).rejects.toMatchObject({
    code: 'NEW_ACCOUNT_CARD_LIMIT',
    limits,
    message: 'New accounts can pay up to $30.00 per 24 hours and $100.00 per 7 days by card. You can spend $5.49 more within these limits.'
  })
})
