import { describe, expect, it, vi } from 'vitest'
import { listenForShellCommerce, shellCommerceMessage } from '../features/shop/commerceAnalytics'
import { pending, sessionId } from '../lib/analytics'

vi.mock('../lib/shell', async (importOriginal) => ({
  ...await importOriginal<typeof import('../lib/shell')>(),
  inShell: true
}))

const ACCOUNT = '0x' + 'aa'.repeat(20)

describe('hosted commerce analytics', () => {
  it('queues only the current account’s consent-routed aggregate fields', () => {
    const first = pending().length
    const dispose = listenForShellCommerce(ACCOUNT)
    const post = (data: unknown, origin = location.origin) => {
      window.dispatchEvent(new MessageEvent('message', { source: window.parent, origin, data }))
    }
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
})
