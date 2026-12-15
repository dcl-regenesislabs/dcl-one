// The screens captures/capture.ts photographs: each one the real components, drawn from fixed data, so what they show
// depends on the code alone. Add a view where a screen or a state is built, beside the flow it belongs to.
import type { ReactNode } from 'react'
import {
  ShopEthereumChecks,
  ShopEthereumReview,
  ShopEthereumSend,
  type ShopEthereumFunds,
  type ShopEthereumItem
} from '@dcl/one-ui'

export type CaptureView = {
  /** `<area>/<flow>/<state>`, in lowercase words joined by hyphens: the file's name and what `--views` matches. */
  id: string
  /** What a reader sees, in a sentence. */
  title: string
  /**
   * Texts the drawn view must show, which tell its state from the flow's others: a capture without them is not of
   * this state. Matched case-insensitively against the page's rendered text, whitespace collapsed.
   */
  shows: readonly string[]
  render(): ReactNode
}

const noop = () => undefined
const MANA = 10n ** 18n
const micro = (n: number) => BigInt(n) * 10n ** 12n
const PRICE = 13_500n * MANA
// Cards load only https or root-relative images: the capture page serves the gallery's pictures
// (gallery/src/examples/assets) at /assets/.
const ITEM: ShopEthereumItem = {
  name: 'Sunset Estate',
  kind: 'Estate',
  image: '/assets/place-thumbnail.webp'
}
const SUBJECT = 'This Estate'
const TX = 'https://etherscan.io/tx/0x1'
// $0.04975555 a MANA and $3,400.12345678 an ETH, at a price feed's eight decimals.
const USD = {
  mana: { rate: 4_975_555n, decimals: 8 },
  eth: { rate: 340_012_345_678n, decimals: 8 }
}
const funds = (mana: bigint | null, eth: bigint | null): ShopEthereumFunds => ({
  mana: { needed: PRICE, balance: mana },
  eth: { likelyFee: micro(1200), maxFee: micro(3800), balance: eth }
})

/** Paying on Ethereum from an email account: the checks, the review, sending, and how it ends. */
const SHOP_ETHEREUM: CaptureView[] = [
  {
    id: 'shop/ethereum/checking',
    title: 'Checks: reading the balances',
    shows: ['MANA on Ethereum Checking…', 'ETH for the network fee Checking…'],
    render: () => (
      <ShopEthereumChecks
        subject={SUBJECT}
        funds="checking"
        onContinue={noop}
        onRetry={noop}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/checks-short',
    title: 'Checks: enough MANA, not enough ETH for the fee',
    shows: ['13,500 needed · you have 15,000 Ready', 'you have 0.0005 Buy ETH'],
    render: () => (
      <ShopEthereumChecks
        subject={SUBJECT}
        funds={funds(15_000n * MANA, micro(500))}
        onContinue={noop}
        onBuyMana={noop}
        onBuyEth={noop}
        onRetry={noop}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/checks-ready',
    title: 'Checks: ready to continue',
    shows: ['you have 15,000 Ready', 'you have 0.021 Ready'],
    render: () => (
      <ShopEthereumChecks
        subject={SUBJECT}
        funds={funds(15_000n * MANA, micro(21_000))}
        onContinue={noop}
        onBuyMana={noop}
        onBuyEth={noop}
        onRetry={noop}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/checks-unread',
    title: 'Checks: short on MANA, and the ETH balance could not be read',
    shows: ['you have 4,000 Buy MANA', "We couldn't check your ETH balance Try again"],
    render: () => (
      <ShopEthereumChecks
        subject={SUBJECT}
        funds={funds(4_000n * MANA, null)}
        onContinue={noop}
        onBuyMana={noop}
        onBuyEth={noop}
        onRetry={noop}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/review',
    title: 'Review: authorize the MANA, then buy',
    shows: ['Authorize MANA: lets the Marketplace spend the 13,500 MANA.', 'Authorize and buy'],
    render: () => (
      <ShopEthereumReview
        item={ITEM}
        spender="the Marketplace"
        price={PRICE}
        fee={{ likely: micro(1200), max: micro(3800) }}
        steps={['approve', 'buy']}
        usd={USD}
        onConfirm={noop}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/review-one-step',
    title: 'Review: already authorized, one step',
    shows: ['up to 0.0019 Buy', 'sends it from your email account'],
    render: () => (
      <ShopEthereumReview
        item={ITEM}
        spender="the Marketplace"
        price={PRICE}
        fee={{ likely: micro(600), max: micro(1900) }}
        steps={['buy']}
        usd={USD}
        onConfirm={noop}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/review-usd-cap',
    title: 'Review: a price set in USD, authorized up to its cap',
    shows: ['Authorize MANA: lets the Marketplace spend up to 14,000 MANA.'],
    render: () => (
      <ShopEthereumReview
        item={ITEM}
        spender="the Marketplace"
        price={PRICE}
        approve={14_000n * MANA}
        fee={{ likely: micro(1200), max: micro(3800) }}
        steps={['approve', 'buy']}
        usd={USD}
        onConfirm={noop}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/sending-first',
    title: 'Sending: the authorization is on its way',
    shows: ['Authorizing MANA: waiting for the network', 'Buying: not sent yet'],
    render: () => (
      <ShopEthereumSend
        state={{
          kind: 'sending',
          steps: [
            { step: 'approve', state: 'sent' },
            { step: 'buy', state: 'waiting' }
          ]
        }}
        txUrl={TX}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/sending-purchase',
    title: 'Sending: authorized, the purchase is on its way',
    shows: ['MANA authorized Buying: waiting for the network'],
    render: () => (
      <ShopEthereumSend
        state={{
          kind: 'sending',
          steps: [
            { step: 'approve', state: 'confirmed' },
            { step: 'buy', state: 'sent' }
          ]
        }}
        txUrl={TX}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/fee-moved',
    title: 'The fee went up before sending: confirm the new one',
    // Before anything was sent: what tells it from the fee going up after the authorization.
    shows: [
      'Nothing was sent and nothing was charged.',
      'up to 0.0051 · you have 0.021 Confirm the new fee'
    ],
    render: () => (
      <ShopEthereumSend
        state={{
          kind: 'fee-moved',
          steps: [
            { step: 'approve', state: 'waiting' },
            { step: 'buy', state: 'waiting' }
          ],
          confirmedMax: micro(3800),
          fee: { likely: micro(1600), max: micro(5100) },
          ethBalance: micro(21_000)
        }}
        usd={USD}
        onConfirmFee={noop}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/fee-moved-short',
    title: 'The fee went up and the ETH no longer covers it: buy ETH',
    shows: ['You need more ETH for the new fee. Buy ETH'],
    render: () => (
      <ShopEthereumSend
        state={{
          kind: 'fee-moved',
          steps: [
            { step: 'approve', state: 'waiting' },
            { step: 'buy', state: 'waiting' }
          ],
          confirmedMax: micro(3800),
          fee: { likely: micro(1600), max: micro(5100) },
          ethBalance: micro(4000)
        }}
        usd={USD}
        onConfirmFee={noop}
        onBuyEth={noop}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/fee-moved-after-approval',
    title: 'The fee went up after the authorization was confirmed',
    shows: [
      'MANA authorized fee paid · 0.0008 ETH Buying: not sent yet',
      'If you cancel, the approval stays'
    ],
    render: () => (
      <ShopEthereumSend
        state={{
          kind: 'fee-moved',
          steps: [
            { step: 'approve', state: 'confirmed', fee: micro(800) },
            { step: 'buy', state: 'waiting' }
          ],
          confirmedMax: micro(3000),
          fee: { likely: micro(1600), max: micro(5100) },
          ethBalance: micro(21_000)
        }}
        usd={USD}
        onConfirmFee={noop}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/complete',
    title: 'Purchase complete',
    shows: ['Purchase complete!', 'Bought fee paid · 0.0011 ETH', 'My items Continue shopping'],
    render: () => (
      <ShopEthereumSend
        state={{
          kind: 'complete',
          item: ITEM,
          price: PRICE,
          steps: [
            { step: 'approve', state: 'confirmed', fee: micro(800) },
            { step: 'buy', state: 'confirmed', fee: micro(1100) }
          ]
        }}
        txUrl={TX}
        onMyItems={noop}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/failed',
    title: 'The purchase failed on the network',
    shows: ['Buy turned down fee spent · 0.0011 ETH'],
    render: () => (
      <ShopEthereumSend
        state={{
          kind: 'failed',
          reason: 'reverted',
          steps: [
            { step: 'approve', state: 'confirmed', fee: micro(800) },
            { step: 'buy', state: 'failed', fee: micro(1100) }
          ]
        }}
        txUrl={TX}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/stopped-after-approval',
    title: 'Stopped after the authorization',
    shows: ['The rest of your purchase was stopped before it was sent.'],
    render: () => (
      <ShopEthereumSend
        state={{
          kind: 'failed',
          reason: 'rejected',
          steps: [
            { step: 'approve', state: 'confirmed', fee: micro(800) },
            { step: 'buy', state: 'waiting' }
          ]
        }}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/stopped-sold',
    title: 'Stopped before sending: someone else bought it first',
    shows: ['Someone else bought it first, so nothing was sent. Nothing was charged.'],
    render: () => (
      <ShopEthereumSend
        state={{ kind: 'failed', reason: 'rejected', cause: 'sold', steps: [] }}
        onClose={noop}
      />
    )
  },
  {
    id: 'shop/ethereum/unconfirmed',
    title: 'Sent, but not confirmed yet',
    shows: ["Ethereum hasn't confirmed your purchase yet."],
    render: () => <ShopEthereumSend state={{ kind: 'unconfirmed' }} txUrl={TX} onClose={noop} />
  }
]

export const CAPTURE_VIEWS: readonly CaptureView[] = [...SHOP_ETHEREUM]
