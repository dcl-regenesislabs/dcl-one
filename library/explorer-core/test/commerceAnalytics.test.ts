import { describe, expect, it, vi } from 'vitest'
import { listenForShellCommerce, shellCommerceMessage, trackCreditsFallback } from '../features/shop/commerceAnalytics'
import { pending, sessionId } from '../lib/analytics'

vi.mock('../lib/shell', async (importOriginal) => ({
  ...await importOriginal<typeof import('../lib/shell')>(),
  inShell: true
}))

const ACCOUNT = '0x' + 'aa'.repeat(20)
const post = (data: unknown, origin = location.origin, source: Window | null = window.parent) => {
  window.dispatchEvent(new MessageEvent('message', { source, origin, data }))
}

describe('hosted commerce analytics', () => {
  it('keeps only aggregate values before posting a receipt with its payer', () => {
    expect(shellCommerceMessage(ACCOUNT, 'Shop Completed Purchase', {
      items_count: 2, payment_type: 'mana', wallet: ACCOUNT, email: 'private@example.invalid',
      items: [{ id: 'private' }], order_id: 123, transaction_hash: 'private', partial: ACCOUNT
    })).toEqual({
      type: 'bevy-shell:commerce-analytics', account: ACCOUNT, event: 'Shop Completed Purchase',
      properties: { items_count: 2, payment_type: 'mana' }
    })
    expect(shellCommerceMessage(ACCOUNT, 'Shop Completed Buy Credits', {
      pack_usd: Infinity, credits: 'provider-order-id', provider: ACCOUNT
    }).properties).toEqual({})
  })

  it('accepts a known receipt from the shell and rejects malformed envelopes', () => {
    const from = pending().length
    const dispose = listenForShellCommerce(ACCOUNT)
    const message = shellCommerceMessage(ACCOUNT, 'Shop Started Purchase', {})
    try {
      post({ ...message, event: 'Shop--Started_PURCHASE ' })
      post({ ...message, event: 'Unknown purchase type' })
      post({ ...message, properties: [ACCOUNT] })
      post(message, location.origin, null)
      expect(pending().slice(from)).toEqual([])
      post(shellCommerceMessage(ACCOUNT, 'Shop Started Purchase', { payment_type: 'mana' }))
      expect(pending().slice(from)).toMatchObject([{
        event: 'Shop Started Purchase',
        properties: { payment_type: 'mana', platform: 'explorer', session_id: sessionId() }
      }])
    } finally {
      dispose?.()
    }
  })

  it('records the HUD fallback with its fixed source and reason', () => {
    trackCreditsFallback()
    expect(pending().at(-1)?.properties).toEqual({
      source: 'shop', reason: 'checkout_unavailable', platform: 'explorer', session_id: sessionId()
    })
  })

  it('queues only the current account’s consent-routed aggregate fields', () => {
    const first = pending().length
    const dispose = listenForShellCommerce(ACCOUNT)
    try {
      const completion = shellCommerceMessage(ACCOUNT, 'Shop Completed Purchase', {
        items_count: 2,
        payment_type: 'credits',
        partial: false,
        no_crypto_step: ACCOUNT,
        items: ['private purchase'],
        transaction_hash: 'example transaction',
        order_id: 'example order',
        wallet: ACCOUNT,
        platform: 'override'
      })
      post(completion, 'https://other.invalid')
      post({ ...completion, account: 'different-account' })
      post({ ...completion, event: 'Custom Payment Payload' })
      post(completion)
      expect(pending().slice(first)).toMatchObject([
        { event: 'Shop Completed Purchase' }
      ])
      expect(pending().at(-1)?.properties).toEqual({
        items_count: 2, payment_type: 'credits', partial: false, platform: 'explorer', session_id: sessionId()
      })

      post(shellCommerceMessage(ACCOUNT, 'Shop Completed Buy Credits', {
        credits: 40, pack_usd: 'masked_123', provider: 'pi_example_id', order_id: 'example order'
      }))
      expect(pending().at(-1)?.properties).toEqual({ credits: 40, platform: 'explorer', session_id: sessionId() })

      post(shellCommerceMessage(ACCOUNT, 'Shop Buy Credits Pending', {
        step: 'poll_timeout', pack_usd: 5.99, provider: 'pi_example_id'
      }))
      expect(pending().at(-1)?.properties).toEqual({ step: 'poll_timeout', pack_usd: 5.99, platform: 'explorer', session_id: sessionId() })

      post(shellCommerceMessage(ACCOUNT, 'credits_purchase_retry_clicked', {
        checkout_source: 'cart', order_id: 'example order', wallet: ACCOUNT
      }))
      expect(pending().at(-1)?.properties).toEqual({ checkout_source: 'cart', platform: 'explorer', session_id: sessionId() })
    } finally {
      dispose?.()
    }
  })

  it('leaves the direct HUD fallback event outside the shell protocol', () => {
    const from = pending().length
    const dispose = listenForShellCommerce(ACCOUNT)
    try {
      const message = shellCommerceMessage(ACCOUNT, 'credits_topup_opened', { source: 'shop', reason: 'checkout_unavailable' })
      post({ ...message, event: 'credits_buy_fallback_web' })
      expect(pending().slice(from)).toEqual([])
    } finally {
      dispose?.()
    }
  })
})
