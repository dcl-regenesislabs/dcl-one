import { describe, expect, it, vi } from 'vitest'
import { createShopApi, ShopApiError } from '@shop/api/client'
import { createShopClient, type ShopClient } from '@shop/api/shop'
import { createPackCheckoutReal } from '@dcl/one-ui/apps/shop/credits/payments-stripe'

describe('card checkout limits', () => {
  it('explains the limit and preserves its structured details', async () => {
    const body = { code: 'NEW_ACCOUNT_CARD_LIMIT', dailyLimitUsdCents: 3000, weeklyLimitUsdCents: 10000, remainingUsdCents: 549 }
    const client = createShopClient(createShopApi({
      base: 'https://example.com', mode: 'canonical',
      signer: { address: '0x0000000000000000000000000000000000000001', sign: async () => ({}) },
      transport: async () => ({ status: 403, body: JSON.stringify({ ...body, error: 'limit reached' }) })
    }))
    await expect(createPackCheckoutReal('pack', client)).rejects.toMatchObject({
      body: { ...body, error: 'limit reached' },
      code: 'NEW_ACCOUNT_CARD_LIMIT',
      message: 'New accounts can pay up to $30.00 per 24 hours and $100.00 per 7 days by card. You can spend $5.49 more within these limits.'
    })
  })
  it('preserves other refusals', async () => {
    const error = new ShopApiError('payment dispute', 403, '/shop-api/v1/pack-orders')
    const client = { packs: { order: vi.fn().mockRejectedValue(error) } } as unknown as ShopClient
    await expect(createPackCheckoutReal('pack', client)).rejects.toBe(error)
    expect(error.message).toBe('payment dispute')
  })
})
