import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import type { ManaWei, UsdCents } from '../../../shop/model/money'
import {
  ShopPaymentMethodStep,
  type ShopPaymentMethodStepProps,
  type StepRails
} from './ShopPaymentMethodStep'

const WEI = 10n ** 18n
const mana = (n: number) => (BigInt(n) * WEI) as ManaWei
const combined = {
  priceCents: 1000 as UsdCents,
  creditsCents: 600 as UsdCents,
  credits: 6,
  manaWei: mana(4)
}

function step(rails: StepRails, extra: Partial<ShopPaymentMethodStepProps> = {}) {
  const props: ShopPaymentMethodStepProps = {
    display: { name: 'Hat', rarity: 'epic' },
    priceCredits: 10,
    rails,
    priceManaWei: mana(10),
    balanceCredits: 20,
    manaBalanceWei: mana(50),
    onPick: vi.fn(),
    ready: true,
    onBuy: vi.fn(),
    onClose: vi.fn(),
    ...extra
  }
  render(<ShopPaymentMethodStep {...props} />)
  return props
}

const credits = () => screen.getByTestId('pay-with-credits')
const manaRow = () => screen.getByTestId('pay-with-mana')
const buy = () => screen.getByTestId('confirm-payment')

describe('ShopPaymentMethodStep', () => {
  it('should tick the Credits first when they pay, and buy on that rail', () => {
    const props = step({ credits: { credits: 10 }, mana: { manaWei: mana(10) }, combined: null })
    expect(credits()).toHaveAttribute('aria-checked', 'true')
    expect(manaRow()).toHaveAttribute('aria-checked', 'false')
    expect(props.onPick).toHaveBeenLastCalledWith('credits')
    fireEvent.click(buy())
    expect(props.onBuy).toHaveBeenCalledWith('credits')
  })

  it('should swap the pick when both rails pay alone, never tick both', () => {
    const props = step({ credits: { credits: 10 }, mana: { manaWei: mana(10) }, combined: null })
    fireEvent.click(manaRow())
    expect(manaRow()).toHaveAttribute('aria-checked', 'true')
    expect(credits()).toHaveAttribute('aria-checked', 'false')
    expect(props.onPick).toHaveBeenLastCalledWith('mana')
  })

  it('should seed both on a split and explain a single tick that cannot pay alone', () => {
    const props = step(
      { credits: null, mana: null, combined },
      { balanceCredits: 6, manaBalanceWei: mana(4) }
    )
    expect(credits()).toHaveAttribute('aria-checked', 'true')
    expect(manaRow()).toHaveAttribute('aria-checked', 'true')
    expect(props.onPick).toHaveBeenLastCalledWith('combined')
    expect(screen.getByTestId('pay-with-mana-amount')).toHaveTextContent('4')

    fireEvent.click(manaRow())
    expect(screen.getByTestId('payment-method-alone')).toHaveTextContent(
      "Your Credits don't cover this"
    )
    expect(buy()).toBeDisabled()
    expect(props.onPick).toHaveBeenLastCalledWith(null)
  })

  it('should keep a rail that cannot pay unticked, with its reason', () => {
    const props = step(
      { credits: null, mana: { manaWei: mana(10) }, combined: null },
      { balanceCredits: 3 }
    )
    expect(credits()).toHaveAttribute('aria-disabled', 'true')
    expect(credits()).toHaveAccessibleDescription('Not enough Credits')
    fireEvent.click(credits())
    expect(credits()).toHaveAttribute('aria-checked', 'false')
    expect(manaRow()).toHaveAttribute('aria-checked', 'true')
    expect(props.onPick).toHaveBeenLastCalledWith('mana')
  })

  it('should not claim a shortfall for a Credits balance it could not read', () => {
    step({ credits: null, mana: { manaWei: mana(10) }, combined: null }, { balanceCredits: null })
    expect(credits()).not.toHaveAccessibleDescription('Not enough Credits')
  })

  it('should hold Buy until the purchase is ready, and close on its own button', () => {
    const props = step({ credits: { credits: 10 }, mana: null, combined: null }, { ready: false })
    expect(buy()).toBeDisabled()
    fireEvent.click(buy())
    expect(props.onBuy).not.toHaveBeenCalled()
    fireEvent.click(screen.getByTestId('buy-modal-close'))
    expect(props.onClose).toHaveBeenCalledTimes(1)
  })

  it('should leave Buy disabled when no rail pays', () => {
    const props = step(
      { credits: null, mana: null, combined: null },
      { balanceCredits: 0, manaBalanceWei: mana(0) }
    )
    expect(buy()).toBeDisabled()
    expect(props.onPick).toHaveBeenLastCalledWith(null)
  })

  it('reads the asset price with its unit before any hover, the coin and the title aside', () => {
    step({ credits: { credits: 1250 }, mana: null, combined: null }, { priceCredits: 1250 })
    expect(readText(screen.getByTestId('asset-price'))).toBe('1,250 Credits')
  })
})

/** What a screen reader reads of an element: its text without aria-hidden subtrees. A title is an attribute, never read. */
function readText(element: Element): string {
  const walk = (node: Node): string =>
    node.nodeType === Node.TEXT_NODE
      ? (node.textContent ?? '')
      : node instanceof Element && node.getAttribute('aria-hidden') === 'true'
        ? ''
        : [...node.childNodes].map(walk).join('')
  return walk(element).replace(/\s+/g, ' ').trim()
}
