import { fireEvent, render, screen, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { ShopBuyGuideDialog } from './ShopBuyGuideDialog'

describe('ShopBuyGuideDialog', () => {
  it("should list what buying on Ethereum takes: the price in Ethereum MANA, ETH for the fee and a web3 wallet", () => {
    render(<ShopBuyGuideDialog network="ethereum" price="2" onClose={() => undefined} />)
    const guide = screen.getByTestId('buy-guide')
    expect(guide).toHaveTextContent('2 MANA on Ethereum')
    expect(guide).toHaveTextContent('Some ETH on Ethereum, to pay the network fee (gas)')
    expect(guide).toHaveTextContent("an email account can't pay on Ethereum")
    expect(guide).toHaveTextContent('Account › Wallets')
  })

  it("should name Polygon's coin for a Polygon item", () => {
    render(<ShopBuyGuideDialog network="polygon" price={null} onClose={() => undefined} />)
    expect(screen.getByTestId('buy-guide')).toHaveTextContent('Some POL on Polygon')
  })

  it('should switch to a web3 wallet, saying it signs the email account out, and link the wallet setup guide', () => {
    const onUseWallet = vi.fn()
    render(
      <ShopBuyGuideDialog network="ethereum" price="2" onClose={() => undefined} onUseWallet={onUseWallet} setupUrl="https://example.org/wallets" />
    )
    const guide = screen.getByTestId('buy-guide')
    expect(guide).toHaveTextContent("You'll sign out of your email account and come back to this item.")
    expect(within(guide).getByRole('link', { name: 'Learn how to set one up' })).toHaveAttribute('href', 'https://example.org/wallets')
    fireEvent.click(within(guide).getByRole('button', { name: 'Switch to a web3 wallet' }))
    expect(onUseWallet).toHaveBeenCalledOnce()
  })

  it('should offer no switch without a way to switch', () => {
    render(<ShopBuyGuideDialog network="ethereum" price="2" onClose={() => undefined} />)
    expect(screen.queryByRole('button', { name: 'Switch to a web3 wallet' })).toBeNull()
  })
})
