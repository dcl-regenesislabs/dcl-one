import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import { listenForShellCommerce, shellCommerceMessage } from '../features/shop/commerceAnalytics'
import { pending, sessionId } from '../lib/analytics'

interface CommerceWireCase {
  event: Parameters<typeof shellCommerceMessage>[1]
  input: Record<string, unknown>
  expected: Record<string, unknown>
}

const commerceWire: CommerceWireCase[] = JSON.parse(readFileSync(resolve(
  __dirname, '../../../rendering/bevy-explorer/source/crates/analytics/tests/fixtures/commerce-wire.json'
), 'utf8'))

vi.mock('../lib/shell', async (importOriginal) => ({
  ...await importOriginal<typeof import('../lib/shell')>(),
  inShell: true
}))

const ACCOUNT = '0x' + 'aa'.repeat(20)
const post = (data: unknown, origin = location.origin) => {
  window.dispatchEvent(new MessageEvent('message', { source: window.parent, origin, data }))
}

describe('hosted commerce analytics', () => {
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

  // The engine runs these same inputs against its independent final allowlist.
  it.each(commerceWire)('forwards only permitted shell fields for $event', ({ event, input, expected }) => {
    const from = pending().length
    const dispose = listenForShellCommerce(ACCOUNT)
    try {
      post(shellCommerceMessage(ACCOUNT, event, input))
      const entries = pending().slice(from)
      expect(entries.map((entry) => [entry.event, entry.properties])).toEqual([[event, {
        ...expected,
        ...(event.startsWith('donation_') ? {} : { platform: 'explorer' }),
        session_id: sessionId()
      }]])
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
